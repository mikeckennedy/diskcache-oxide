# Upgrading across a format change

You bump diskcache-oxide in `requirements.txt`, deploy, and restart. Most of the time that's all: a release that keeps the on-disk format opens your caches as they were, warm, and [every 1.x release keeps it](#what-1x-promises). When a release changes the format, it can't read a cache written the old way, and it won't write into one either. Instead of failing, it opens a new, empty cache in a subdirectory named for its format and logs a warning. Your app keeps running, and the old cache stays put until you remove it.

## What 1.x promises

1.0 is a promise about what won't change. From 1.0 on:

- **Your cache stays warm.** Every 1.x release opens a cache made by 1.0 or by any later 1.x release, as it is. A new on-disk format waits for 2.0, which would open a cache of its own in a subdirectory, as the rest of this page describes.
- **Old and new 1.x workers can share a cache during a deploy.** A later 1.x release may add a kind of value. An older worker that meets one raises [ForeignValueError](../reference/ForeignValueError.md#diskcache_oxide.ForeignValueError) (a miss under `on_decode_error='miss'`, which is `durable=True`'s default) and leaves the entry in place. Nothing stores such a value until your code uses the feature that does: upgrading alone never does. [0.6.10](#a-release-that-adds-a-kind-of-value-0.6.10) was the first release of that kind, and the advice there holds for the next one.
- **Code that runs on 1.0 runs on every 1.x.** No public name, argument, default or exception type is removed or changes its meaning. Public means everything `diskcache_oxide` exports whose name doesn't start with an underscore, plus [DjangoCache](../reference/DjangoCache.md#diskcache_oxide.DjangoCache), its `OPTIONS` and `diskcache_oxide.djangocache.close_all()`. A dictionary of counts, such as the one `durable_stats()` returns, may gain keys. An argument added later is keyword-only, and a call that raises today may work in a later release. That covers the behaviors that differ from diskcache without raising, listed under [Divergences](../user-guide/divergences.md), and the defaults: no pickle, msgpack, a 60-second `timeout`, 8 shards, a 1 GiB `size_limit` and maintenance every 5 minutes.
- **The protocols don't grow.** [CacheLike](../reference/CacheLike.md#diskcache_oxide.CacheLike), [TransactionalCacheLike](../reference/TransactionalCacheLike.md#diskcache_oxide.TransactionalCacheLike), [ShardedCacheLike](../reference/ShardedCacheLike.md#diskcache_oxide.ShardedCacheLike) and [StreamingCacheLike](../reference/StreamingCacheLike.md#diskcache_oxide.StreamingCacheLike) get no new methods, and their methods get no new parameters. A class you wrote to match one, such as a fake for your tests, keeps matching. A new capability gets a protocol of its own.

Three limits on sharing a cache between releases:

- An older worker still overwrites, expires and evicts every entry as usual, the ones it can't read included. A miss there usually ends in a recompute and an overwrite, so the two sides can keep replacing each other's value until the deploy finishes.
- A `pop` that loses a race for its entry eight times in a row removes the value before decoding it, so an older worker can remove a value it couldn't have read.
- A value your own code decodes can be unreadable to the old code: a pickled value whose class only the new code has, or a [registered type](../user-guide/serialization.md#your-own-types) whose fields changed. That counts as a value nothing can read. Under `on_decode_error='miss'`, which is `durable=True`'s default, the old worker removes it when it reads it, and a `pop` or `pull` removes it under any setting.

Not promised:

- Speed and memory figures.
- The wording of log lines and error messages.
- Anything whose name starts with an underscore, such as `_wal_stats()`.
- The bundled SQLite's version and compile options.
- Which Python versions are supported. A new one may be added, and one past its end of life dropped, in any 1.x release.
- Caches made before 1.0. One made by 0.2.3 or later opens warm all the same: 1.0 writes format 3, as every release since 0.2.3 has, and a cache saved by 0.6.11 is opened and read back in every test run.

What the promise rules out until 2.0: new key types (integers past 64 bits, dates), key and tag tuples nested more than 32 deep, a different way of choosing a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache) shard, and a changed database schema. Each would change the bytes a key is stored under, the shard it lives in, or what an older release finds when it opens the file.

## Which releases change the format

From 1.0 on, only a new major version, and it says so first in its [changelog](https://github.com/mikeckennedy/diskcache-oxide/blob/main/CHANGELOG.md) entry. Before 1.0, a release that changed the format bumped the minor version. A minor bump didn't always mean a format change, though: 0.3.5 kept format 3 from 0.2.3, so moving from 0.2.3 to 0.3.5 kept every cache warm. The format number belongs to the data, not to the library version: 0.1.2 wrote format 2, and 0.2.3 and every release since, 1.0 included, write format 3.

## What happens at the upgrade

Say a cache lives at `/var/lib/my-app/cache/pages`, made by 0.1.2 (format 2), and you deploy 0.3.5 (format 3). The first time 0.3.5 opens `Cache('/var/lib/my-app/cache/pages')`, it reads the database's format, sees 2, and opens `/var/lib/my-app/cache/pages/diskcache-oxide-format-3` instead, creating it empty. It logs this at `WARNING` on the `diskcache_oxide` logger:

``` text
/var/lib/my-app/cache/pages holds a cache made by an older diskcache-oxide (format 2), so this build (format 3) is using /var/lib/my-app/cache/pages/diskcache-oxide-format-3 instead; once no older process uses it, call remove_old_formats() or delete the old files there, keeping diskcache-oxide-format-3
```

0.3.5 never reads the old cache's entries or changes its contents: it reads only its format. (If that read is the last connection to close on the old database, SQLite may checkpoint its write-ahead log into the database file, which changes no data.) Your code doesn't change: it still says `Cache('/var/lib/my-app/cache/pages')`, and the handle's `directory` attribute reports where the cache really is, `/var/lib/my-app/cache/pages/diskcache-oxide-format-3`. To open the same cache again, pass the original directory, not `directory`: the original picks the right subdirectory for whichever release opens it, and a versioned subdirectory opened directly never moves on the next format change.

- **Every later open uses the subdirectory.** Once `diskcache-oxide-format-3` exists, every 0.3.5 worker opens it, whatever the root holds. So all your new workers share one cache, even after the old files are gone.
- **The warning comes once per process.** Each worker logs it on its first open of that cache, worded as "still holds" once the subdirectory already exists, until the old files are removed. Then it stops.
- **A [`Caches`](../user-guide/caches.md) registry** opens the cache the same way, with no [NullCache](../reference/NullCache.md#diskcache_oxide.NullCache) and no retry: a format change isn't an open error any more.
- **A [`FanoutCache`](../user-guide/fanoutcache.md) moves as a whole.** If its root's manifest or any of its shards is in another format, the whole root opens in `diskcache-oxide-format-3`, as a new root with its own shards. Never one shard alone.
- **Both directions.** If you roll back from a newer release to 0.3.5 and the root holds the newer format, 0.3.5 opens `diskcache-oxide-format-3` the same way, and the warning says the cache was made by a newer diskcache-oxide. Releases before 0.3.5 don't know this rule: 0.2.3 and 0.1.2 raise [FormatMismatchError](../reference/FormatMismatchError.md#diskcache_oxide.FormatMismatchError) when they meet a newer format, as they always did.

## While old and new workers both run

A rolling deploy runs old and new workers side by side for a while. With a format change they don't share a cache: old workers keep theirs at the root, new workers use the subdirectory. For the length of the overlap:

- **Invalidation reaches one side only.** A worker that deletes a key after a database update deletes it from its own format's cache. The other side keeps serving the old value until it expires. Keep the overlap short, and keep an `expire` on cached values, so it can't last long.
- **Coordination splits in two.** A [job claim](run-once.md) made on one side doesn't stop the other, so a scheduled job can run once per side. A [rate limit](rate-limiting.md) counts each side separately, so a client can get up to twice its limit. Locks and semaphores from the [Coordination](../user-guide/coordination.md) guide don't exclude workers on the other side.

If any of that is a problem for your app, stop every old worker before starting the new ones. The new release still opens its own subdirectory and leaves the old cache alone.

## Cleaning up the old cache

The old cache stays at the root, taking disk space, until something removes it. `remove_old_formats()` does that. Call it on any handle once no older worker is left:

``` python
from diskcache_oxide import Cache

cache = Cache('/var/lib/my-app/cache/pages')
removed = cache.remove_old_formats()
print(removed)  # the database files, manifests and directories it removed
```

With a registry, `caches.remove_old_formats()` runs it for every registered cache and returns what each removed (or `None`, logged, for one it couldn't open or clean). State caches, opened directly as in the [recommended setup](web-workers.md#the-recommended-setup), aren't registered, so clean each of them too, as the example app's [`deploy_cleanup.py`](https://github.com/mikeckennedy/diskcache-oxide/blob/main/examples/webapp/app/deploy_cleanup.py) does:

``` python
import logging

from myapp.caching import caches, coordination, jobs, sessions

log = logging.getLogger('myapp')

removed: list[str] = []
for name, paths in caches.remove_old_formats().items():
    if paths is None:
        log.error('could not clean cache %s (see the error above)', name)
    removed += paths or []
for state in (sessions, coordination, jobs):
    removed += state.remove_old_formats()
```

> **Warning: It doesn't check whether an old worker is still running**
>
> `remove_old_formats()` removes the old cache the moment you call it. It has no way to tell whether a process running an older diskcache-oxide still uses those files, so stop or replace every old worker first, and drain any [work queue](work-queues.md) they share.
>
> If an old worker is still running when you call it, on Linux and macOS its cache can be corrupted until that worker restarts: errors such as "database disk image is malformed", or wrong results, not just misses. That's the same as running `rm -rf` on the directory under it. Everything that worker kept in its cache is gone: queued items, counters, sessions. The damage stays inside the old-format files, though: new workers never read them. On Windows, a file an old worker still has open can't be deleted: it's left in place, named in a warning, and the next call removes it once that worker is gone.

Good places to call it: from your deploy script after the old workers have stopped, from a job [one worker claims](run-once.md) after the deploy, or at every startup if your deploys never run old and new workers at the same time. Calling it again is harmless: with nothing old left, it returns `[]`.

What it removes:

- The root's own cache when its format is older than the running release's: the database (`diskcache-oxide.sqlite` and its `-wal`, `-shm` and `-journal` files) and its value files, or for a FanoutCache its shard directories and manifest.
- Any `diskcache-oxide-format-M` subdirectory holding a cache in a format older than the running release's.

What it never removes:

- A cache in the running release's format, or a newer one. A rolled-back release can't wipe the newer release's warm cache.
- Anything diskcache-oxide didn't write. Other files in the directory stay, and a directory is removed only once it's empty.
- Anything behind a symbolic link.
- An empty database file that may still be being created: one in a versioned subdirectory, a shard, or one at the root less than 10 minutes old. An older empty one at the root holds nothing and is removed: it's what an old worker leaves behind when it reopens a removed cache.
- A database this process has open.
- A cache whose format it can't read. That one is left and logged.

It logs what it removed at `INFO`, and anything it left, with the reason, at `WARNING`.

If you'd rather clean up by hand, with every old worker stopped: delete `diskcache-oxide.sqlite*` and the two-character hex directories at the root (for a FanoutCache root, the `000`, `001` … shard directories and the `diskcache-oxide-fanout` file), and keep `diskcache-oxide-format-3`. Don't delete the whole directory: that deletes the new cache too.

After the cleanup the cache stays in `diskcache-oxide-format-3`. It never moves back to the root on its own, because moving it would mean starting cold.

> **Note: 0.2.3 workers and the subdirectory**
>
> 0.2.3 writes format 3 too, but it doesn't know about `diskcache-oxide-format-3`. If 0.2.3 workers still run after the root's old cache is removed, they find an empty root and create a format-3 cache there, while 0.3.5 and later workers keep using the subdirectory.
>
> That's safe: both caches work, and nothing is corrupted or lost. It's not ideal: the two sets of workers no longer share a cache, so invalidation, locks, job claims and rate limits don't cross between them, as during any overlap. If that matters for your app, upgrade the 0.2.3 workers, or clean up after they're gone. Otherwise it's fine to leave. Once the last 0.2.3 worker is gone, the root's cache is just unused: delete it by hand if you like. `remove_old_formats()` leaves it, because it's in the current format.

## State that isn't really cache

A cache entry can be rebuilt from somewhere else. Some of what apps keep in a cache directory can't be, and a format change starts that state over in the new cache. Deal with each kind before you upgrade, or at least before you clean up:

- **[Work queues](work-queues.md).** Items queued by old workers stay in the old cache, where new workers never see them. Let the old workers drain the queue until `peek(prefix=...)` returns `(None, None)` before you stop them, and before you call `remove_old_formats()`.
- **[Counters](counters.md).** New workers count from zero in the new cache. Run the flush job once more with the old release before its last worker stops. If that isn't practical, a once-a-minute flush loses under a minute of counts.
- **[Sessions](sessions.md).** Everyone is logged out. Upgrade at a quiet hour, or tell users ahead of time. During a rolling deploy, a user who lands on a new worker looks logged out, and after signing in again can bounce back to an old worker where that session doesn't exist. If your app keeps sessions in the cache, stop the old workers before starting the new ones.
- **[Job claims](run-once.md), rate limits and [single-use keys](single-use-keys.md).** These expire on their own anyway. After the upgrade, a claimed job may run again and a client's rate limit starts over. A one-time token issued before the upgrade stops working, so a password reset link from just before the deploy has to be requested again.

## A release that adds a kind of value: 0.6.10

Not every change to what's on disk is a new format. 0.6.10 adds compressed values (see [Large values](../user-guide/large-values.md)) inside format 3: it opens the caches 0.3.5 to 0.5.8 made, warm, with no subdirectory and no warning, and old and new workers share the one cache through a rolling deploy.

What an older worker can't do is read a value 0.6.10 stored compressed. It raises [ForeignValueError](../reference/ForeignValueError.md#diskcache_oxide.ForeignValueError) for that key (a miss under `on_decode_error='miss'`, which is `durable=True`'s default), leaves the entry as it is, and still deletes, overwrites, expires and evicts it correctly, so nothing is damaged and nothing leaks. And 0.6.10 only compresses when you use something new: a value stored from a file or an iterable with `read=True`, `compress_all=True`, or `compress=` on a call. Code that worked on 0.5.8 writes nothing an older worker can't read.

So upgrade every worker first, then start using the new calls. If new code has to go out while old workers are still running, have every new worker open the cache with `compress=False` until they're gone, and don't pass `compress=` on a call meanwhile. The setting is stored in the cache, so dropping the argument afterwards leaves it off: turn it back on by opening with `compress=3`, which each worker picks up as it restarts (a running worker keeps the setting it read when it first opened the cache).

## Things to know

- **Settings stored in the cache don't carry over.** `size_limit`, `cull_limit` and `eviction_policy` are stored in the database. The new cache takes them from the constructor, or the defaults. A value you changed at runtime with `reset()` has to be set again, so pass it to the constructor or to `register()` instead.
- **A rare race at the first open.** If the old cache is deleted at the very moment the first new worker moves to the subdirectory, another new worker starting in that instant can create its cache at the root instead. Both caches work, but they're separate until those workers restart. Deleting old files only after the warning has shown the new workers are up, as above, avoids it.
- **The same goes for a FanoutCache created twice at once.** An old and a new release creating the same new FanoutCache root at the same moment can each win some of its shards. The new release then moves to the subdirectory, and the old one fails on the shards it lost.
- **A cache made by a newer release** gives 0.2.3 and earlier a [FormatMismatchError](../reference/FormatMismatchError.md#diskcache_oxide.FormatMismatchError), saying it was made by a newer diskcache-oxide. That's an old worker meeting a new cache: upgrade it, or point it at another directory. See [Errors and what to do about them](../user-guide/errors.md#formatmismatcherror-a-database-this-version-cant-read).
- **If you used a directory per version before.** Earlier versions of this page suggested putting each minor version's caches in a directory of its own, such as `/var/cache/my-app/v0.2`. That still works, but it starts cold on every minor bump, format change or not. To keep a warm cache across upgrades, point your app at one directory and let a format change use the subdirectory. Delete the old per-version directories once nothing uses them.
- **It's always safe to start cold.** Deleting a cache's directory with every worker stopped loses what was in it and nothing else. If a cache is ever in doubt, that's the fix.
