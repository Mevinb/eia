use bytes::Bytes;
use eia::engine::{AdmissionError, Cache, CacheConfig, LruPolicy, PutOptions, entry_size};
use eia::lease::LeaseCoordinator;
use eia::shadow::ShadowLru;
use eia::state::{ServerState, StateConfig, start_sweeper};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn expired_writes_cannot_replace_or_evict_live_entries() {
    let config = CacheConfig {
        max_entries: 1,
        max_bytes: 1024,
    };
    let mut cache = Cache::new(config, LruPolicy::new());
    let mut shadow = ShadowLru::new(config);
    let past = Instant::now();
    let now = past + Duration::from_secs(1);
    let future = now + Duration::from_secs(1);
    let options = |deadline| PutOptions {
        expires_at: Some(deadline),
        ..Default::default()
    };
    let key = Bytes::from_static(b"a");
    cache
        .put_at(key.clone(), Bytes::from("live"), options(future), now)
        .unwrap();
    shadow
        .insert(key.clone(), b"live", Some(future), now)
        .unwrap();
    let metadata = shadow.metadata_bytes();
    let seq = cache.peek(&key).unwrap().seq_id;

    for deadline in [past, now] {
        for incoming in [key.clone(), Bytes::from("b")] {
            assert_eq!(
                cache
                    .put_at(
                        incoming.clone(),
                        Bytes::from("stale"),
                        options(deadline),
                        now
                    )
                    .unwrap_err(),
                AdmissionError::AlreadyExpired
            );
            assert_eq!(
                shadow
                    .insert(incoming, b"stale", Some(deadline), now)
                    .unwrap_err(),
                AdmissionError::AlreadyExpired
            );
        }
    }

    let resident = cache.peek(&key).unwrap();
    assert_eq!(resident.value, b"live"[..]);
    assert_eq!(resident.expires_at, Some(future));
    assert_eq!(resident.seq_id, seq);
    assert_eq!(cache.bytes_used(), entry_size(&key, b"live"));
    assert_eq!(
        (cache.entry_count(), cache.expirations(), cache.evictions()),
        (1, 0, 0)
    );
    assert_eq!(shadow.oldest_key(), Some(&key));
    assert_eq!(shadow.expiration(&key), Some(future));
    assert_eq!(shadow.bytes_used(), cache.bytes_used());
    assert_eq!(shadow.metadata_bytes(), metadata);
    cache.get(&key, now).unwrap();
    assert_eq!(cache.peek(&key).unwrap().seq_id, seq + 1);
}

#[test]
fn sweeper_shutdown_does_not_wait_for_the_state_lock() {
    let state = Arc::new(Mutex::new(ServerState::new(
        StateConfig::default(),
        LruPolicy::new(),
        LeaseCoordinator::with_seed(0),
    )));
    let guard = state.lock().unwrap();
    let worker = start_sweeper(&state, Duration::from_millis(1));
    // Only the sweeper can upgrade its weak reference. Wait for it to reach
    // the contended lock before testing shutdown.
    let deadline = Instant::now() + Duration::from_secs(2);
    while Arc::strong_count(&state) == 1 {
        assert!(Instant::now() < deadline, "sweeper never started");
        thread::yield_now();
    }
    let (done, finished) = mpsc::channel();
    let join = thread::spawn(move || {
        drop(worker);
        done.send(()).unwrap();
    });
    let result = finished.recv_timeout(Duration::from_secs(2));
    drop(guard);
    join.join().unwrap();
    result.expect("sweeper needed the state lock to shut down");
}
