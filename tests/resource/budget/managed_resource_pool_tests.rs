// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Tests for shared pools with automatically released permits.

use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::sync::Arc;
use std::sync::mpsc;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::Duration;
use std::time::Instant;

use proptest::prelude::prop;
use proptest::prelude::prop_assert;
use proptest::prelude::prop_assert_eq;
use proptest::prelude::proptest;
use qubit_atomic::atomic::primitive::AtomicUsize;
use qubit_budget::InsufficientBudgetError;
use qubit_budget::ManagedResourcePermit;
use qubit_budget::ManagedResourcePool;
use qubit_budget::ResourceLimit;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TestResource {
    OpenFiles,
}

#[test]
fn test_drop_releases_acquired_capacity() {
    let pool = ManagedResourcePool::new(TestResource::OpenFiles, 2_u64);
    {
        let permit = pool.try_acquire(2).expect("capacity should fit");
        assert_eq!(permit.resource(), &TestResource::OpenFiles);
        assert_eq!(permit.amount(), 2);
        assert_eq!(pool.available(), 0);
    }
    assert_eq!(pool.available(), 2);
}

#[test]
fn test_clones_share_capacity_and_failure_is_atomic() {
    let pool = ManagedResourcePool::new(TestResource::OpenFiles, 2_u64);
    let clone = pool.clone();
    let _permit = pool.try_acquire(2).expect("capacity should fit");
    let error = clone
        .try_acquire(1)
        .expect_err("shared capacity should be exhausted");
    assert!(matches!(
        error,
        InsufficientBudgetError {
            resource: TestResource::OpenFiles,
            limit: 2,
            remaining: 0,
            requested: 1,
        }
    ));
    assert_eq!(pool.available(), 0);
}

#[test]
fn test_release_consumes_permit_and_restores_capacity() {
    let pool = ManagedResourcePool::new(TestResource::OpenFiles, 1_u64);
    pool.try_acquire(1).expect("capacity should fit").release();
    assert_eq!(pool.available(), 1);
}

#[test]
fn test_unwinding_releases_capacity() {
    let pool = ManagedResourcePool::new(TestResource::OpenFiles, 1_u64);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _permit = pool.try_acquire(1).expect("capacity should fit");
        panic!("exercise permit drop during unwinding");
    }));
    assert!(result.is_err());
    assert_eq!(pool.available(), 1);
}

#[test]
fn test_permit_can_move_to_another_thread() {
    let pool = ManagedResourcePool::new(TestResource::OpenFiles, 1_u64);
    let permit = pool.try_acquire(1).expect("capacity should fit");
    thread::spawn(move || drop(permit))
        .join()
        .expect("permit thread should finish");
    assert_eq!(pool.available(), 1);
}

/// Verifies contending acquisitions never exceed capacity, failed attempts do
/// not corrupt the pool, and dropping all permits restores full capacity.
#[test]
fn test_contending_acquisitions_preserve_capacity() {
    const CAPACITY: usize = 3;
    const THREADS: usize = 8;
    let result = run_contending_workers(CAPACITY, THREADS, FailureInjection::None);
    assert_eq!(result.failure, None);
    assert!(result.recovered);
}

const WORKER_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum FailureInjection {
    None,
    PanicBeforeFirstReport,
    PanicAfterReadinessTimeout,
    ControllerEarlyExit,
}

#[derive(Debug, PartialEq, Eq)]
enum WorkerMessage {
    Ready(usize),
    Acquired(usize, bool),
    Panicked(usize),
    Finished(usize),
}

struct WorkerRunResult {
    failure: Option<String>,
    recovered: bool,
}

fn run_contending_workers(
    capacity: usize,
    worker_count: usize,
    failure: FailureInjection,
) -> WorkerRunResult {
    let pool = ManagedResourcePool::new(TestResource::OpenFiles, capacity);
    let held = Arc::new(AtomicUsize::new(0));
    let maximum_held = Arc::new(AtomicUsize::new(0));
    let (report_tx, report_rx) = mpsc::channel();
    let (mut workers, mut start_txs, mut finish_txs) = (Vec::new(), Vec::new(), Vec::new());

    for index in 0..worker_count {
        let pool = pool.clone();
        let held = Arc::clone(&held);
        let maximum_held = Arc::clone(&maximum_held);
        let report_tx = report_tx.clone();
        let (start_tx, start_rx) = mpsc::channel::<()>();
        let (finish_tx, finish_rx) = mpsc::channel::<()>();
        start_txs.push(start_tx);
        finish_txs.push(finish_tx);
        let should_panic =
            matches!(failure, FailureInjection::PanicBeforeFirstReport) && index == 0;
        let should_timeout =
            matches!(failure, FailureInjection::PanicAfterReadinessTimeout) && index == 0;
        workers.push(thread::spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                if should_timeout {
                    thread::sleep(WORKER_TIMEOUT + Duration::from_millis(50));
                    panic!("injected panic after readiness timeout");
                }
                if should_panic {
                    panic!("injected worker panic before acquisition report");
                }
                report_tx
                    .send(WorkerMessage::Ready(index))
                    .expect("controller is collecting readiness");
                // Sending or closing this worker's channel releases the gate.
                let _ = start_rx.recv();
                let permit = pool.try_acquire(1).ok();
                if permit.is_some() {
                    let current = held.seq_cst().fetch_add(1) + 1;
                    maximum_held.seq_cst().fetch_max(current);
                }
                let acquired = permit.is_some();
                let _ = report_tx.send(WorkerMessage::Acquired(index, acquired));
                // Keep a successful permit alive until the controller has
                // checked the concurrent capacity snapshot.
                let _ = finish_rx.recv();
                drop(permit);
                if acquired {
                    held.seq_cst().fetch_sub(1);
                }
            }));
            if outcome.is_err() {
                let _ = report_tx.send(WorkerMessage::Panicked(index));
            }
            let _ = report_tx.send(WorkerMessage::Finished(index));
        }));
    }
    drop(report_tx);

    let mut first_failure = None;
    let mut acquired = 0;
    let mut failed_acquisitions = 0;
    let mut ready_workers = 0;
    let readiness_deadline = Instant::now() + WORKER_TIMEOUT;
    {
        for _ in 0..worker_count {
            let remaining = readiness_deadline.saturating_duration_since(Instant::now());
            match report_rx.recv_timeout(remaining) {
                Ok(WorkerMessage::Ready(_)) => ready_workers += 1,
                Ok(WorkerMessage::Acquired(index, _)) => {
                    first_failure = Some(format!(
                        "worker {index} reported acquisition before start release"
                    ));
                    break;
                }
                Ok(WorkerMessage::Panicked(index)) => {
                    first_failure = Some(format!("worker {index} panicked before ready report"));
                    break;
                }
                Ok(WorkerMessage::Finished(index)) => {
                    first_failure = Some(format!("worker {index} finished without ready report"));
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {
                    first_failure = Some("timed out waiting for ready reports".to_owned());
                    break;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    first_failure =
                        Some("all workers disconnected before ready reports".to_owned());
                    break;
                }
            }
        }
    }

    // Release each worker only after every expected readiness report has
    // arrived. Closing the channels below also releases workers on failures.
    if first_failure.is_none() && ready_workers == worker_count {
        if matches!(failure, FailureInjection::ControllerEarlyExit) {
            // This injection deliberately starts workers before failing. Do
            // not trigger it until a permit is known to be held.
            for tx in &start_txs {
                let _ = tx.send(());
            }
            let mut got_success = false;
            for _ in 0..worker_count {
                match report_rx.recv_timeout(WORKER_TIMEOUT) {
                    Ok(WorkerMessage::Acquired(index, true)) => {
                        acquired += 1;
                        got_success = true;
                        if held.load_seq_cst() == 0 || pool.available() >= capacity {
                            first_failure =
                                Some(format!("worker {index} success report without held permit"));
                        }
                        break;
                    }
                    Ok(WorkerMessage::Acquired(_, false)) => failed_acquisitions += 1,
                    Ok(WorkerMessage::Panicked(index)) => {
                        first_failure =
                            Some(format!("worker {index} panicked before acquisition report"));
                        break;
                    }
                    Ok(WorkerMessage::Ready(_)) => {}
                    Ok(WorkerMessage::Finished(index)) => {
                        first_failure = Some(format!(
                            "worker {index} finished without acquisition report"
                        ));
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        first_failure = Some(
                            "timed out waiting for successful acquisition before injected exit"
                                .to_owned(),
                        );
                        break;
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        first_failure =
                            Some("workers disconnected before successful acquisition".to_owned());
                        break;
                    }
                }
            }
            if first_failure.is_none() && got_success {
                first_failure = Some("injected controller early exit".to_owned());
            }
        } else {
            for tx in &start_txs {
                let _ = tx.send(());
            }
            for _ in 0..worker_count {
                match report_rx.recv_timeout(WORKER_TIMEOUT) {
                    Ok(WorkerMessage::Acquired(_, true)) => acquired += 1,
                    Ok(WorkerMessage::Acquired(_, false)) => failed_acquisitions += 1,
                    Ok(WorkerMessage::Panicked(index)) => {
                        first_failure =
                            Some(format!("worker {index} panicked before acquisition report"));
                        break;
                    }
                    Ok(WorkerMessage::Ready(_)) => {}
                    Ok(WorkerMessage::Finished(index)) => {
                        first_failure = Some(format!(
                            "worker {index} finished without acquisition report"
                        ));
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        first_failure =
                            Some("timed out waiting for acquisition reports".to_owned());
                        break;
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        first_failure =
                            Some("all workers disconnected before acquisition reports".to_owned());
                        break;
                    }
                }
            }
        }
    }

    if first_failure.is_none() {
        let held_now = held.load_seq_cst();
        if acquired != capacity
            || failed_acquisitions != worker_count - capacity
            || held_now != capacity
            || maximum_held.load_seq_cst() > capacity
            || pool.available() != 0
            || pool.in_use() != capacity
        {
            first_failure = Some(format!(
                "held-capacity snapshot mismatch: acquired={acquired}, failed={failed_acquisitions}, held={held_now}, available={}, in_use={}",
                pool.available(),
                pool.in_use()
            ));
        }
    }

    // Always release live workers before waiting for their completion or
    // joining.
    drop(start_txs);
    drop(finish_txs);
    let mut completed = 0;
    while completed < worker_count {
        match report_rx.recv_timeout(WORKER_TIMEOUT) {
            Ok(WorkerMessage::Panicked(index)) => {
                first_failure.get_or_insert_with(|| format!("worker {index} panicked"));
            }
            Ok(WorkerMessage::Finished(_)) => completed += 1,
            Ok(WorkerMessage::Acquired(_, _)) => {}
            Ok(WorkerMessage::Ready(_)) => {}
            Err(RecvTimeoutError::Timeout) => {
                first_failure
                    .get_or_insert_with(|| "timed out waiting for worker cleanup".to_owned());
                break;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let all_joined = completed == worker_count;
    let mut threads_recovered = false;
    if all_joined {
        let (join_tx, join_rx) = mpsc::channel();
        let joiner = thread::Builder::new()
            .name("managed-pool-worker-joiner".to_owned())
            .spawn(move || {
                let panic_indices: Vec<_> = workers
                    .into_iter()
                    .enumerate()
                    .filter_map(|(index, worker)| worker.join().is_err().then_some(index))
                    .collect();
                let _ = join_tx.send(panic_indices);
            });
        match joiner {
            Ok(_) => match join_rx.recv_timeout(WORKER_TIMEOUT) {
                Ok(indices) if indices.is_empty() => threads_recovered = true,
                Ok(indices) => {
                    first_failure.get_or_insert_with(|| {
                        format!("worker panic escaped boundary: {indices:?}")
                    });
                }
                Err(RecvTimeoutError::Timeout) => {
                    first_failure
                        .get_or_insert_with(|| "timed out recovering worker threads".to_owned());
                }
                Err(RecvTimeoutError::Disconnected) => {
                    first_failure.get_or_insert_with(|| "worker joiner disconnected".to_owned());
                }
            },
            Err(error) => {
                first_failure
                    .get_or_insert_with(|| format!("could not start bounded joiner: {error}"));
            }
        }
    }
    let recovered = threads_recovered
        && held.load_seq_cst() == 0
        && pool.available() == capacity
        && pool.in_use() == 0;
    if first_failure.is_none() && !recovered {
        first_failure = Some("pool capacity was not restored after release".to_owned());
    }
    WorkerRunResult {
        failure: first_failure,
        recovered,
    }
}

#[test]
fn test_worker_panic_before_report_releases_and_recovers_other_workers() {
    let result = run_contending_workers(1, 3, FailureInjection::PanicBeforeFirstReport);
    assert_eq!(
        result.failure.as_deref(),
        Some("worker 0 panicked before ready report")
    );
    assert!(result.recovered);
}

#[test]
fn test_readiness_timeout_preserves_first_failure_diagnostic() {
    let result = run_contending_workers(1, 3, FailureInjection::PanicAfterReadinessTimeout);
    assert_eq!(
        result.failure.as_deref(),
        Some("timed out waiting for ready reports")
    );
    assert!(result.recovered);
}

#[test]
fn test_controller_early_exit_releases_and_recovers_workers() {
    let result = run_contending_workers(1, 3, FailureInjection::ControllerEarlyExit);
    assert_eq!(
        result.failure.as_deref(),
        Some("injected controller early exit")
    );
    assert!(result.recovered);
}

#[test]
fn test_zero_quantity_preserves_pool_state() {
    let pool = ManagedResourcePool::new(TestResource::OpenFiles, 1_u64);
    let permit = pool.try_acquire(0).expect("zero should always fit");
    assert_eq!(pool.available(), 1);
    drop(permit);
    assert_eq!(pool.available(), 1);
}

#[test]
fn test_from_limit_and_accessors_preserve_configuration() {
    let limit = ResourceLimit::new(TestResource::OpenFiles, 3_u64);
    let pool = ManagedResourcePool::from_limit(limit);
    assert_eq!(pool.resource(), &TestResource::OpenFiles);
    assert_eq!(pool.resource_limit(), &limit);
    assert_eq!(pool.capacity(), 3);
    assert_eq!(pool.available(), 3);
    assert_eq!(pool.in_use(), 0);
}

proptest! {
    #[test]
    fn test_permit_sequences_preserve_pool_invariants(
        maximum in 0_u64..=64,
        operations in prop::collection::vec((0_u8..4, 0_u64..=96, 0_usize..64), 1..64),
    ) {
        let pool = ManagedResourcePool::new(TestResource::OpenFiles, maximum);
        let other = pool.clone();
        let mut held: Vec<ManagedResourcePermit<TestResource>> = Vec::new();
        for (operation, amount, index) in operations {
            let before_used: u64 = held.iter().map(ManagedResourcePermit::amount).sum();
            let before_available = maximum - before_used;
            match operation {
                0 | 1 => {
                    let handle = if operation == 0 { &pool } else { &other };
                    match handle.try_acquire(amount) {
                        Ok(permit) => {
                            prop_assert!(amount <= before_available);
                            prop_assert_eq!(permit.amount(), amount);
                            held.push(permit);
                        }
                        Err(error) => {
                            prop_assert!(amount > before_available);
                            prop_assert_eq!(error.resource(), &TestResource::OpenFiles);
                            prop_assert_eq!(error.limit(), maximum);
                            prop_assert_eq!(error.remaining(), before_available);
                            prop_assert_eq!(error.requested(), amount);
                            prop_assert_eq!(pool.available(), before_available);
                        }
                    }
                }
                2 if !held.is_empty() => {
                    let selected = index % held.len();
                    drop(held.swap_remove(selected));
                }
                3 if !held.is_empty() => {
                    let selected = index % held.len();
                    held.swap_remove(selected).release();
                }
                _ => {}
            }
            let used: u64 = held.iter().map(ManagedResourcePermit::amount).sum();
            prop_assert!(used <= maximum);
            prop_assert_eq!(pool.in_use(), used);
            prop_assert_eq!(pool.available(), maximum - used);
            prop_assert_eq!(other.available(), maximum - used);
        }
        drop(held);
        prop_assert_eq!(pool.available(), maximum);
        prop_assert_eq!(pool.in_use(), 0);
    }
}

#[test]
fn test_miri_managed_resource_permit_lifecycle() {
    let pool = ManagedResourcePool::new(TestResource::OpenFiles, 3_u64);
    let other = pool.clone();
    let first = pool.try_acquire(1).expect("one fits");
    let second = other.try_acquire(2).expect("two fit");
    assert_eq!(pool.available(), 0);
    let error = other.try_acquire(1).expect_err("shared pool exhausted");
    assert_eq!(error.remaining(), 0);
    first.release();
    assert_eq!(other.available(), 1);
    drop(second);
    assert_eq!(pool.available(), 3);
    let last = other.try_acquire(3).expect("capacity reusable");
    drop(pool);
    drop(other);
    assert_eq!(last.amount(), 3);
    assert_eq!(last.resource(), &TestResource::OpenFiles);
    drop(last);
}
