# FanoutCache.check()

Check the database and the value files against each other, as diskcache's `check()`.

Usage

[Source](https://github.com/mikeckennedy/diskcache-oxide/blob/main/python/diskcache_oxide/_core.pyi#L1941-L1981)

``` python
FanoutCache.check(
    fix=False,
    retry=False,
)
```

Reports, as a list of `warnings.WarningMessage` (nothing is issued through `warnings`): lines of SQLite's `integrity_check`; a spilled entry whose value file is missing or the wrong size (`file not found: ...`, `wrong file size: ...`); a file in a value folder, or the cache directory, that no entry names and that is over an hour old (`unknown file: ...`, an [UnknownFileWarning](../reference/UnknownFileWarning.md#diskcache_oxide.UnknownFileWarning); a younger one may be a writer's in flight); an entry with a column of the wrong SQLite type, as a damaged page leaves it (`damaged row N: its COLUMN is stored as TYPE`); an entry whose key or tag can't be read (`damaged row N: its key can't be read (WHY)`, or `its tag`), which for a key whose bytes don't parse makes iteration raise [CorruptKeyError](../reference/CorruptKeyError.md#diskcache_oxide.CorruptKeyError) until it's removed; in a [FanoutCache](../reference/FanoutCache.md#diskcache_oxide.FanoutCache), an entry in a shard its key doesn't hash to, which no lookup finds (`misplaced row N: ...`); a stored total or next sequence number that is damaged the same way (`damaged cache state: its COLUMN is stored as TYPE`); and stored totals that don't match the rows. A damaged key that still reads as some other key can't be told from a real one. Empty value folders aren't reported: they're normal on an open cache. Runs in short steps, so writers and forks aren't held up, apart from `integrity_check`, `VACUUM` and the index rebuild.

## Parameters

`fix: bool = False`  
Also repair: if `integrity_check` found anything, rebuild the indexes from the table first (`REINDEX`, under the write lock; reported as `indexes rebuilt from the table`; when damage left two entries with one key it can't be done, which is reported as `the indexes couldn't be rebuilt, so nothing was repaired: WHY`, and the rest of the call then only reports); remove an entry whose file is missing or the wrong size, with a damaged column (it reads as a miss, or raises), with a key or tag that can't be read, or in the wrong shard; remove unknown files in value folders (never elsewhere; each under the write lock, so it waits for an open transaction, whose uncommitted entry may be the one naming the file), sweep empty value folders, correct the totals, then `VACUUM` and checkpoint. `VACUUM` writes the whole database through the write-ahead log and needs a temporary copy of it in `SQLITE_TMPDIR`, `TMPDIR` or `/tmp`; forks and writers wait for it.

`retry: bool = False`  
On a [Timeout](../reference/Timeout.md#diskcache_oxide.Timeout), start again until it gets through.

## Raises

`RuntimeError`  
Inside this thread's own `transact()` block.

`Timeout`  
A step waited longer than `timeout` (and `retry` is False): with `fix`, that includes a transaction held open elsewhere for the whole of it.
