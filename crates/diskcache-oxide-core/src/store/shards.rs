//! Opening and closing a `FanoutCache`'s shards as one (plan 13, sections 3 and 4).
//!
//! A `FanoutCache` is N ordinary stores. What's specific to it lives here: every shard opens under
//! the caller's one deadline with its share of the connection and size budgets, a shard that fails
//! releases the ones opened before it, and a close releases every shard under one gate level with
//! one checkpoint budget, so neither waits N times the budget behind a stuck fork. The manifest is
//! the caller's: it opens it (`fanout::open_manifest`) before any shard.
// Opening runs inside the Python layer's `detach`, which plan 37 leaves as it is: the calls here are
// already made with the interpreter released.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::borrow::Borrow;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{DEFAULT_MAX_CONNECTIONS, OpenOptions, RELEASE_BUDGET, Requested, Role, Store};
use crate::fanout::{Manifest, shard_dirname};
use crate::gate::{GATE, SharedGuard};
use crate::schema::MIN_SIZE_LIMIT;
use crate::{Error, Result, lockwait};

impl Store {
    /// The total `max_connections` a `FanoutCache` with `shards` shards gets when none is asked
    /// for: two per shard, and never fewer than a plain cache's [`DEFAULT_MAX_CONNECTIONS`]. One
    /// per shard left threads sharing a handle waiting for a shard's only connection, 16-31% below a
    /// plain cache (plan 12, M2); two gets 97-98% of 32's read rate. The default 8 shards so take
    /// 16 connections, and D-023's memory bound for the whole cache is about `16 × sqlite_cache_size`.
    #[must_use]
    pub fn default_total_connections(shards: u32) -> u64 {
        DEFAULT_MAX_CONNECTIONS.max(2 * u64::from(shards))
    }

    /// Whether `base`'s `max_connections` and `size_limit` totals split over `shards` shards, as
    /// [`Store::open_shards`] splits them: `InvalidSetting` naming the one that doesn't. Touches no
    /// disk, so an open can check its settings against a count before it creates anything.
    pub fn check_shard_settings(base: &OpenOptions, shards: u32) -> Result<()> {
        split_connections(base.max_connections, shards)?;
        if let Some(total) = base.requested.size_limit {
            split_size_limit("size_limit", total, shards)?;
        }
        split_size_limit("the default size_limit", base.default_size_limit, shards).map(|_| ())
    }

    /// Opens every shard of the `FanoutCache` whose root manifest is `manifest`, under `deadline`.
    ///
    /// `base` is the root's settings: `directory` is the root, and `max_connections`,
    /// `requested.size_limit` and `default_size_limit` are totals for the whole cache, split here
    /// (see `split_connections` and `split_size_limit`). Every other setting applies to each
    /// shard as is; `role` is set per shard. If a shard fails to open, the shards opened before it
    /// are released before its error is returned, without waiting (the open has used its budget). A
    /// timeout's number is left for the caller, as for [`Store::open_until`].
    ///
    /// Shards whose database already has content open first, and only then are missing or empty
    /// ones created (plan 26, M4). So a root in another format is refused, and redirected, before
    /// anything is created inside it: a missing shard ahead of an old one would otherwise be made in
    /// this build's format, in the old build's root. The stores come back in shard order either way.
    pub fn open_shards(base: &OpenOptions, manifest: Manifest, deadline: Instant) -> Result<Vec<Arc<Self>>> {
        let count = manifest.shards();
        let connections = split_connections(base.max_connections, count)?;
        let size_limit =
            base.requested.size_limit.map(|total| split_size_limit("size_limit", total, count)).transpose()?;
        let default_size_limit = split_size_limit("the default size_limit", base.default_size_limit, count)?;
        let options: Vec<OpenOptions> = (0..count)
            .zip(connections)
            .map(|(index, max_connections)| OpenOptions {
                directory: base.directory.join(shard_dirname(index as usize)),
                requested: Requested { size_limit, ..base.requested },
                max_connections,
                role: Role::Shard { index, count },
                default_size_limit,
                ..base.clone()
            })
            .collect();
        let has_content = |o: &OpenOptions| {
            std::fs::metadata(crate::open::db_path(&o.directory)).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
        };
        let (existing, new): (Vec<usize>, Vec<usize>) = (0..options.len()).partition(|&i| has_content(&options[i]));
        // Every shard, before any is opened or joined: joining a live shard writes the limits this
        // open passed, so in a child that can't use shard k (plan 32, D-020) the shards before it
        // would otherwise be changed, on disk and for the parent, before k refused. Under a gate
        // level, so a child's after-fork scan has run; what's unusable never changes after that.
        {
            let _gate = super::enter_until(deadline)?;
            for shard in &options {
                super::check_usable_at(&crate::open::db_path(&shard.directory))?;
            }
        }
        let mut opened: Vec<Option<Arc<Self>>> = vec![None; options.len()];
        for index in existing.into_iter().chain(new) {
            match Self::open_until(&options[index], deadline) {
                Ok(store) => opened[index] = Some(store),
                Err(error) => {
                    let opened: Vec<Arc<Self>> = opened.into_iter().flatten().collect();
                    release_all(&opened, GATE.try_enter_shared(), deadline);
                    return Err(error);
                }
            }
        }
        Ok(opened.into_iter().flatten().collect())
    }

    /// Releases one handle on each of `stores`, as `FanoutCache.close()` does: with
    /// `checkpoint_budget`, the last handle on each store first checkpoints a large WAL (as
    /// [`Store::checkpoint_on_close`]), all of them sharing that one budget; then every release runs
    /// under one gate level, waited for at most `RELEASE_BUDGET` (1 s) in all. Behind a fork that
    /// outlasts it, every release is left for the drain at its end. Never fails.
    ///
    /// A store reached after the checkpoint budget is spent still gets its one try, with no wait.
    pub fn close_all(stores: &[&Arc<Self>], checkpoint_budget: Option<Duration>) {
        close_all_within(stores, checkpoint_budget, RELEASE_BUDGET);
    }
}

/// [`Store::close_all`] with the release budget as a parameter, for tests.
pub(super) fn close_all_within(stores: &[&Arc<Store>], checkpoint_budget: Option<Duration>, release_budget: Duration) {
    if let Some(budget) = checkpoint_budget {
        let deadline = lockwait::deadline_after(Instant::now(), budget);
        for store in stores {
            store.checkpoint_on_close(deadline.saturating_duration_since(Instant::now()));
        }
    }
    let deadline = lockwait::deadline_after(Instant::now(), release_budget);
    let gate = GATE.enter_shared_until(deadline);
    release_all(stores, gate, deadline);
}

/// Releases a handle on each of `stores` under `gate`, or, with none (a fork is pending), defers
/// each release to the drain at the end of that fork. The shards it retired then wait for their
/// background turns together, with the gate let go, under one `deadline`: eight shards never wait
/// eight times.
fn release_all<S: Borrow<Arc<Store>>>(stores: &[S], gate: Option<SharedGuard<'_>>, deadline: Instant) {
    match gate {
        // Shards don't sweep yet (plan 17, part 2).
        Some(gate) => {
            let retired: Vec<_> = stores.iter().map(|store| store.borrow().release_under(&gate)).collect();
            drop(gate);
            for (store, retirement) in stores.iter().zip(retired) {
                if retirement.wait_for_turns(deadline) {
                    // As a plain store's last close does (plan 37), under the same deadline.
                    store.borrow().settle_deletes(deadline.max(Instant::now() + super::RELEASE_DELETES_FLOOR));
                }
            }
        }
        None => stores.iter().for_each(|store| store.borrow().defer_release()),
    }
}

/// Splits a `FanoutCache`'s total connection cap over `shards`: `total / shards` each, and the
/// first `total % shards` get one more. Each shard's cap stays local to its own store, which is the
/// point of sharding; a hot shard then has its share, and `max_connections` raises it. Refuses a
/// total below the shard count, which would leave a shard with none.
pub(crate) fn split_connections(total: u64, shards: u32) -> Result<Vec<u64>> {
    let n = u64::from(shards);
    if total < n {
        return Err(Error::InvalidSetting(format!(
            "max_connections must be at least the shard count ({shards}), got {total}: every shard needs a connection"
        )));
    }
    Ok((0..n).map(|i| total / n + u64::from(i < total % n)).collect())
}

/// Splits a total `size_limit` over `shards`, floored: each shard culls on its own, at its share.
/// Each share must still reach [`MIN_SIZE_LIMIT`] (D-005), so the total must be at least `shards`
/// MiB. `what` names the setting in the error.
pub fn split_size_limit(what: &str, total: i64, shards: u32) -> Result<i64> {
    let share = total / i64::from(shards);
    if share < MIN_SIZE_LIMIT {
        return Err(Error::InvalidSetting(format!(
            "{what} must be at least {} bytes for {shards} shards ({MIN_SIZE_LIMIT} each), got {total}",
            MIN_SIZE_LIMIT * i64::from(shards)
        )));
    }
    Ok(share)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::fanout;
    use crate::open::Limits;
    use crate::schema::DEFAULT_SIZE_LIMIT;
    use crate::store::{DEFAULT_CACHE_PAGES, DEFAULT_WAL_SIZE_LIMIT};
    use crate::testutil::TempDir;

    const T: Duration = Duration::from_secs(5);

    fn base(root: &Path) -> OpenOptions {
        OpenOptions {
            directory: root.to_path_buf(),
            timeout: T,
            requested: Requested::default(),
            max_connections: DEFAULT_MAX_CONNECTIONS,
            cache_pages: DEFAULT_CACHE_PAGES,
            wal_size_limit: DEFAULT_WAL_SIZE_LIMIT,
            auto_checkpoint: false,
            role: Role::Plain,
            default_size_limit: DEFAULT_SIZE_LIMIT,
            maintenance: crate::background::Maintenance::OFF,
        }
    }

    fn open(options: &OpenOptions, shards: Option<u32>) -> Result<Vec<Arc<Store>>> {
        let request = match shards {
            None => fanout::ShardRequest::Stored,
            Some(n) => fanout::ShardRequest::Exactly(fanout::Manifest::new(n)?),
        };
        let manifest = fanout::open_manifest(&options.directory, request)?;
        Store::open_shards(options, manifest, lockwait::deadline_after(Instant::now(), T))
    }

    fn close(stores: &[Arc<Store>]) {
        Store::close_all(&stores.iter().collect::<Vec<_>>(), None);
    }

    #[test]
    fn connections_split_evenly_with_the_remainder_first() {
        assert_eq!(split_connections(8, 8).unwrap(), [1; 8]);
        assert_eq!(split_connections(10, 8).unwrap(), [2, 2, 1, 1, 1, 1, 1, 1]);
        assert_eq!(split_connections(16, 8).unwrap(), [2; 8]);
        assert_eq!(split_connections(8, 3).unwrap(), [3, 3, 2]);
        assert_eq!(split_connections(5, 1).unwrap(), [5]);
        let err = split_connections(7, 8).unwrap_err();
        assert!(matches!(&err, Error::InvalidSetting(m) if m.contains("(8)") && m.contains("got 7")), "{err:?}");
    }

    #[test]
    fn the_default_total_is_eight_or_two_per_shard() {
        assert_eq!(Store::default_total_connections(1), 8);
        assert_eq!(Store::default_total_connections(4), 8);
        assert_eq!(Store::default_total_connections(8), 16);
        assert_eq!(Store::default_total_connections(64), 128);
    }

    #[test]
    fn size_limits_split_floored_and_at_least_a_mebibyte_each() {
        assert_eq!(split_size_limit("size_limit", 80 << 20, 8).unwrap(), 10 << 20);
        assert_eq!(split_size_limit("size_limit", (9 << 20) + 7, 8).unwrap(), ((9 << 20) + 7) / 8);
        assert_eq!(split_size_limit("size_limit", 8 << 20, 8).unwrap(), 1 << 20);
        let err = split_size_limit("size_limit", (8 << 20) - 1, 8).unwrap_err();
        assert!(matches!(&err, Error::InvalidSetting(m) if m.contains("8388608")), "{err:?}");
        // The default total divides for every valid count.
        assert_eq!(split_size_limit("d", DEFAULT_SIZE_LIMIT, fanout::MAX_SHARDS).unwrap(), 4 << 20);
    }

    #[test]
    fn a_default_root_gets_eight_shards_one_connection_each_and_a_gibibyte_in_all() {
        let tmp = TempDir::new("shards-default");
        let stores = open(&base(tmp.path()), None).unwrap();
        assert_eq!(stores.len(), 8);
        for (i, store) in stores.iter().enumerate() {
            assert_eq!(store.directory(), tmp.path().join(format!("{i:03}")));
            assert_eq!(store.max_connections.load(Ordering::Acquire), 1);
            assert_eq!(store.role, Role::Shard { index: u32::try_from(i).unwrap(), count: 8 });
        }
        let total: i64 = stores.iter().map(|s| s.cached_limits().size_limit).sum();
        assert_eq!(total, DEFAULT_SIZE_LIMIT, "the default size_limit is divided, not given to every shard");
        close(&stores);
    }

    #[test]
    fn explicit_totals_are_split_and_a_reopen_keeps_them() {
        let tmp = TempDir::new("shards-explicit");
        let options = OpenOptions {
            max_connections: 10,
            requested: Requested {
                size_limit: Some(80 << 20),
                cull_limit: Some(3),
                eviction_policy: None,
                ..Requested::default()
            },
            ..base(tmp.path())
        };
        let stores = open(&options, Some(8)).unwrap();
        let caps: Vec<u64> = stores.iter().map(|s| s.max_connections.load(Ordering::Acquire)).collect();
        assert_eq!(caps, [2, 2, 1, 1, 1, 1, 1, 1]);
        assert!(stores.iter().all(|s| s.cached_limits()
            == Limits {
                size_limit: 10 << 20,
                cull_limit: 3,
                eviction_policy: crate::schema::EvictionPolicy::LeastRecentlyStored,
                compress: crate::compress::DEFAULT_LEVEL,
                compress_all: false,
            }));
        close(&stores);
        let reopened = open(&base(tmp.path()), None).unwrap();
        assert!(reopened.iter().all(|s| s.cached_limits()
            == Limits {
                size_limit: 10 << 20,
                cull_limit: 3,
                eviction_policy: crate::schema::EvictionPolicy::LeastRecentlyStored,
                compress: crate::compress::DEFAULT_LEVEL,
                compress_all: false,
            }));
        close(&reopened);
    }

    #[test]
    fn budgets_that_leave_a_shard_short_are_refused_before_any_shard_exists() {
        let tmp = TempDir::new("shards-short");
        let too_few = OpenOptions { max_connections: 7, ..base(tmp.path()) };
        assert!(matches!(open(&too_few, Some(8)), Err(Error::InvalidSetting(_))));
        let too_small = OpenOptions {
            requested: Requested {
                size_limit: Some(7 << 20),
                cull_limit: None,
                eviction_policy: None,
                ..Requested::default()
            },
            ..base(tmp.path())
        };
        assert!(matches!(open(&too_small, Some(8)), Err(Error::InvalidSetting(_))));
        assert!(!tmp.path().join("000").exists(), "no shard was created");
    }

    #[test]
    fn the_settings_check_matches_what_opening_refuses() {
        let tmp = TempDir::new("shards-check");
        let too_few = OpenOptions { max_connections: 7, ..base(tmp.path()) };
        assert!(
            matches!(Store::check_shard_settings(&too_few, 8), Err(Error::InvalidSetting(m)) if m.contains("max_connections"))
        );
        assert!(Store::check_shard_settings(&too_few, 7).is_ok());
        let small = OpenOptions {
            requested: Requested {
                size_limit: Some(4 << 20),
                cull_limit: None,
                eviction_policy: None,
                ..Requested::default()
            },
            ..base(tmp.path())
        };
        assert!(Store::check_shard_settings(&small, 4).is_ok());
        assert!(
            matches!(Store::check_shard_settings(&small, 8), Err(Error::InvalidSetting(m)) if m.contains("size_limit"))
        );
        // A FanoutCache's defaults (two connections a shard, the default size_limit) fit every count.
        let defaults =
            OpenOptions { max_connections: Store::default_total_connections(fanout::MAX_SHARDS), ..base(tmp.path()) };
        assert!(Store::check_shard_settings(&defaults, fanout::MAX_SHARDS).is_ok(), "the defaults always fit");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0, "the check touched the disk");
    }

    #[test]
    fn shard_directories_are_private_and_a_file_in_their_place_is_an_error() {
        let tmp = TempDir::new("shards-mode");
        let stores = open(&base(tmp.path()), Some(2)).unwrap();
        for name in ["000", "001"] {
            // Owner-only (D-015) on Unix.
            crate::testutil::assert_dir_mode(&tmp.path().join(name), 0o700);
        }
        close(&stores);
        let other = TempDir::new("shards-file");
        fanout::open_manifest(other.path(), fanout::ShardRequest::Exactly(Manifest::new(2).unwrap())).unwrap();
        std::fs::write(other.path().join("000"), b"not a directory").unwrap();
        let err = open(&base(other.path()), None).unwrap_err();
        assert!(matches!(&err, Error::Io { .. }), "{err:?}");
    }

    #[test]
    fn a_root_deleted_before_its_shards_open_is_not_re_created() {
        let tmp = TempDir::new("shards-deleted");
        let root = tmp.path().join("root");
        let manifest = fanout::open_manifest(&root, fanout::ShardRequest::Exactly(Manifest::new(4).unwrap())).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let err = Store::open_shards(&base(&root), manifest, lockwait::deadline_after(Instant::now(), T)).unwrap_err();
        assert!(matches!(&err, Error::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound), "{err:?}");
        assert!(!root.exists(), "a shard open re-created the deleted root");
    }

    /// Plan 28, decision 13 on a `FanoutCache`: closing every shard waits for a background turn on
    /// any of them, under the one release deadline.
    #[test]
    fn closing_every_shard_waits_for_a_background_turn() {
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("shards-turn");
        let root = tmp.path();
        let manifest =
            fanout::open_manifest(root, fanout::ShardRequest::Exactly(fanout::Manifest::new(4).unwrap())).unwrap();
        let stores = Store::open_shards(&base(root), manifest, lockwait::deadline_after(Instant::now(), T)).unwrap();
        let turn = stores[2].begin_background_turn().unwrap();
        let ended = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                ended.store(true, std::sync::atomic::Ordering::SeqCst);
                drop(turn);
            });
            close(&stores);
            assert!(ended.load(std::sync::atomic::Ordering::SeqCst), "the close returned before the turn ended");
        });
        assert!(stores.iter().all(|store| store.is_retired()));
    }

    #[test]
    fn a_shard_that_fails_to_open_releases_the_shards_before_it() {
        let tmp = TempDir::new("shards-fail");
        let root = tmp.path();
        let manifest =
            fanout::open_manifest(root, fanout::ShardRequest::Exactly(fanout::Manifest::new(4).unwrap())).unwrap();
        // Shards 0 and 1 are already open elsewhere in this process, so the failed open joins them.
        let held: Vec<Arc<Store>> = (0..2)
            .map(|index| {
                let directory = root.join(shard_dirname(index as usize));
                Store::open(&OpenOptions { directory, role: Role::Shard { index, count: 4 }, ..base(root) }).unwrap()
            })
            .collect();
        // Shard 2's directory belongs to a plain cache, which a shard never adopts.
        Store::open(&base(&root.join("002"))).unwrap().release_handle();
        let err = Store::open_shards(&base(root), manifest, lockwait::deadline_after(Instant::now(), T)).unwrap_err();
        assert!(matches!(err, Error::RoleMismatch { .. }), "{err:?}");
        for store in &held {
            assert_eq!(
                store.settled_handles(),
                1,
                "the failed open released the handle it took on {:?}",
                store.directory()
            );
        }
        assert!(!root.join("003").exists(), "nothing past the failure was opened");
        close(&held);
    }

    #[test]
    fn close_all_releases_every_shard() {
        let tmp = TempDir::new("shards-close");
        let stores = open(&base(tmp.path()), Some(4)).unwrap();
        Store::close_all(&stores.iter().collect::<Vec<_>>(), Some(Duration::from_millis(100)));
        for store in &stores {
            assert_eq!(store.settled_handles(), 0);
            assert!(store.is_retired());
        }
    }

    /// Gemini's review of plan 32, H2: a reopen with new limits in a process that can't use shard 2
    /// (a child forked inside a transaction on it) changes no shard. It used to join shards 0 and
    /// 1 first, writing the new limits to both, on disk, before shard 2 refused.
    #[test]
    fn a_reopen_with_one_shard_unusable_changes_no_other_shard() {
        let tmp = TempDir::new("shards-one-unusable");
        let stores = open(&base(tmp.path()), Some(4)).unwrap();
        let before: Vec<Limits> = stores.iter().map(|s| s.read_limits(T).unwrap()).collect();
        let handles: Vec<isize> = stores.iter().map(|s| s.settled_handles()).collect();
        let unusable = stores[2].unusable_for_test();
        let mut changed = base(tmp.path());
        changed.requested = Requested {
            size_limit: Some(64 << 20),
            cull_limit: Some(3),
            eviction_policy: Some(crate::schema::EvictionPolicy::None),
            ..Requested::default()
        };
        assert!(matches!(open(&changed, Some(4)), Err(Error::Unusable)));
        drop(unusable);
        let after: Vec<Limits> = stores.iter().map(|s| s.read_limits(T).unwrap()).collect();
        assert_eq!(after, before, "a shard's limits changed before the unusable one refused");
        assert_eq!(stores.iter().map(|s| s.settled_handles()).collect::<Vec<_>>(), handles);
        close(&stores);
    }
}
