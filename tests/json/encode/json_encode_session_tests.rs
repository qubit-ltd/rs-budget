// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;

use qubit_budget::BudgetError;
use qubit_budget::MeasuredBudgetError;
use qubit_budget::QuantityMeasurement;
use qubit_budget::ResourceBudget;
use qubit_budget::ResourceLimit;
use qubit_budget::json::JsonEncodeLimits;
use qubit_budget::json::JsonEncodeSession;
use qubit_budget::json::JsonMeasurement;
use qubit_budget::json::JsonResource;
use qubit_budget::json::JsonValueLimits;

#[test]
fn test_owned_encode_session_accepts_borrowed_resource_identity() {
    let label = String::from("local-output");
    let limits = JsonEncodeLimits::<&str, usize>::builder()
        .output_bytes_limit(ResourceLimit::new(label.as_str(), 2))
        .build();
    let mut session = JsonEncodeSession::from_limits(limits);
    {
        let mut attempt = session.begin_value();
        attempt.try_consume_output_bytes(2).expect("exact output budget fits");
        attempt.commit().expect("empty value accounting commits");
    }
    {
        let mut attempt = session.begin_value();
        assert_eq!(
            attempt.try_consume_output_bytes(1).unwrap_err().resource(),
            &label.as_str()
        );
    }
    assert_eq!(session.output_budget().expect("output budget").used(), 2);
}

/// Verifies that dropping an owned attempt retains accepted output but rolls
/// back staged JSON value accounting.
#[test]
fn test_encode_attempt_drop_keeps_output_and_rolls_back_value() {
    let mut session = JsonEncodeSession::from_limits(
        JsonEncodeLimits::<JsonResource, usize>::builder()
            .max_output_bytes(8)
            .max_nodes(2)
            .build(),
    );
    {
        let mut attempt = session.begin_value();
        attempt.check_output_bytes(3).expect("output fits");
        attempt.try_consume_output_bytes(3).expect("output fits");
        attempt
            .try_admit(JsonMeasurement::Null { depth: 1 })
            .expect("value fits");
    }
    assert_eq!(session.output_budget().expect("configured output").used(), 3);
    assert_eq!(session.value_budget().used_nodes(), Some(0));
}

/// Verifies a poisoned encode attempt returns its value error without
/// publishing staged value accounting.
#[test]
fn test_encode_attempt_poisoned_commit_returns_error() {
    let mut session =
        JsonEncodeSession::from_limits(JsonEncodeLimits::<JsonResource, usize>::builder().max_nodes(1).build());
    let mut attempt = session.begin_value();
    attempt
        .try_admit(JsonMeasurement::Null { depth: 1 })
        .expect("first value fits");
    let first_error = attempt
        .try_admit(JsonMeasurement::Null { depth: 1 })
        .expect_err("second value poisons the attempt");

    let commit_error = attempt.commit().expect_err("poisoned encode attempt cannot commit");

    assert_eq!(commit_error.resource(), first_error.resource());
    assert_eq!(session.value_budget().used_nodes(), Some(0));
}

/// Verifies output failures preserve staged value usage and allow commit.
#[test]
fn test_encode_attempt_output_failures_preserve_staged_usage() {
    let mut session = JsonEncodeSession::from_limits(
        JsonEncodeLimits::<JsonResource, u8>::builder()
            .max_output_bytes(10)
            .max_nodes(4)
            .max_payload_bytes(12)
            .build(),
    );
    {
        let mut first = session.begin_value();
        first.try_consume_output_bytes(3).expect("initial output charge fits");
        first
            .try_admit(JsonMeasurement::String { depth: 1, bytes: 2 })
            .expect("initial payload fits");
        first.commit().expect("initial value commits");
    }

    let mut attempt = session.begin_value();
    attempt
        .try_admit(JsonMeasurement::String { depth: 1, bytes: 3 })
        .expect("additional payload fits before output failures");
    let state_before_failures = (
        attempt.output_budget().expect("output budget").used(),
        attempt.output_budget().expect("output budget").remaining(),
        attempt.used_nodes(),
        attempt.used_payload_bytes(),
    );
    assert_eq!(state_before_failures, (3, 7, Some(2), Some(5)));

    let capacity_error = attempt
        .try_consume_output_bytes(8)
        .expect_err("representable output exceeds remaining capacity");
    assert!(matches!(
        &capacity_error,
        MeasuredBudgetError::Budget(BudgetError::Insufficient {
            resource: JsonResource::OutputBytes,
            limit: 10,
            remaining: 7,
            requested: 8,
        })
    ));
    assert_eq!(capacity_error.resource(), &JsonResource::OutputBytes);
    let capacity_error = capacity_error.budget_error().expect("budget failure");
    assert_eq!(capacity_error.remaining(), Some(7));
    assert_eq!(capacity_error.limit(), Some(10));
    assert_eq!(capacity_error.requested(), Some(8));
    assert_eq!(
        (
            attempt.output_budget().expect("output budget").used(),
            attempt.output_budget().expect("output budget").remaining(),
            attempt.used_nodes(),
            attempt.used_payload_bytes(),
        ),
        state_before_failures,
        "capacity failure preserves output and staged value usage",
    );

    let quantity_error = attempt
        .try_consume_output_bytes(256)
        .expect_err("output quantity cannot be represented by u8");
    assert!(matches!(
        &quantity_error,
        MeasuredBudgetError::Quantity {
            resource: JsonResource::OutputBytes,
            ..
        }
    ));
    assert_eq!(quantity_error.resource(), &JsonResource::OutputBytes);
    let conversion = quantity_error.quantity_error().expect("quantity conversion failure");
    assert_eq!(conversion.target(), "u8");
    assert_eq!(conversion.measurement(), QuantityMeasurement::Usize(256));
    assert_eq!(
        (
            attempt.output_budget().expect("output budget").used(),
            attempt.output_budget().expect("output budget").remaining(),
            attempt.used_nodes(),
            attempt.used_payload_bytes(),
        ),
        state_before_failures,
        "quantity failure preserves output and staged value usage",
    );

    assert_eq!((attempt.used_nodes(), attempt.used_payload_bytes()), (Some(2), Some(5)),);
    attempt.commit().expect("staged value usage commits");

    assert_eq!(session.output_budget().expect("output budget").used(), 3);
    assert_eq!(
        session.output_budget().expect("output budget").remaining(),
        7
    );
    assert_eq!(session.value_budget().used_nodes(), Some(2));
    assert_eq!(session.value_budget().used_payload_bytes(), Some(5));
}

/// Verifies that output checks do not charge output and that an owned session
/// can commit successive value attempts.
#[test]
fn test_encode_attempt_checks_output_and_reuses_session() {
    let mut session = JsonEncodeSession::from_limits(
        JsonEncodeLimits::<JsonResource, usize>::builder()
            .max_output_bytes(4)
            .max_nodes(2)
            .build(),
    );

    let mut first = session.begin_value();
    first.check_output_bytes(4).expect("output fits");
    assert_eq!(first.output_budget().expect("configured output").used(), 0);
    first.try_consume_output_bytes(3).expect("output fits");
    first.try_admit(JsonMeasurement::Null { depth: 1 }).expect("value fits");
    assert_eq!(first.used_nodes(), Some(1));
    first.commit().expect("first attempt commits");

    let mut second = session.begin_value();
    second
        .try_admit(JsonMeasurement::Null { depth: 1 })
        .expect("value fits");
    second.commit().expect("second attempt commits");

    assert_eq!(session.output_budget().expect("configured output").used(), 3);
    assert_eq!(session.value_budget().used_nodes(), Some(2));
}

/// Verifies that an attempt exposes its underlying working transaction.
#[test]
fn test_encode_attempt_value_transaction_mut_exposes_working_state() {
    let mut session = JsonEncodeSession::from_limits(
        JsonEncodeLimits::<JsonResource, usize>::builder()
            .max_payload_bytes(4)
            .build(),
    );
    let mut attempt = session.begin_value();
    attempt
        .value_transaction_mut()
        .try_admit(JsonMeasurement::String { depth: 1, bytes: 3 })
        .expect("string fits");
    assert_eq!(attempt.used_payload_bytes(), Some(3));
    assert_eq!(attempt.remaining_payload_bytes(), Some(1));
    attempt.commit().expect("attempt commits");
    assert_eq!(session.value_budget().used_payload_bytes(), Some(3));
}

/// Verifies that an attempt can lend output and value accounting together.
#[test]
fn test_encode_attempt_split_mut_allows_output_and_value_accounting() {
    let mut session = JsonEncodeSession::from_limits(
        JsonEncodeLimits::<JsonResource, usize>::builder()
            .max_output_bytes(4)
            .max_nodes(1)
            .build(),
    );
    let mut attempt = session.begin_value();
    let (output, value) = attempt.split_mut();
    output
        .expect("configured output")
        .try_consume_usize(4)
        .expect("output fits");
    value.try_admit(JsonMeasurement::Null { depth: 1 }).expect("value fits");
    attempt.commit().expect("attempt commits");

    assert_eq!(session.output_budget().expect("configured output").used(), 4);
    assert_eq!(session.value_budget().used_nodes(), Some(1));
}

/// Verifies that a session borrowing only value accounting can commit an
/// attempt while ignoring unconfigured output accounting.
#[test]
fn test_encode_session_borrowing_value_reuses_committed_budget() {
    let mut value = JsonValueLimits::<JsonResource, usize>::builder()
        .max_nodes(2)
        .build()
        .budget();
    {
        let mut session = JsonEncodeSession::borrowing_value(&mut value);
        let mut attempt = session.begin_value();
        attempt
            .try_consume_output_bytes(99)
            .expect("unconfigured output is ignored");
        attempt
            .try_admit(JsonMeasurement::Null { depth: 1 })
            .expect("value fits");
        attempt.commit().expect("attempt commits");
    }
    assert_eq!(value.used_nodes(), Some(1));
}

/// Verifies encode session accessors across configured and unconfigured
/// storage.
#[test]
fn test_encode_session_accessors_report_configured_budgets() {
    let session = JsonEncodeSession::from_limits(
        JsonEncodeLimits::<JsonResource, usize>::builder()
            .max_output_bytes(8)
            .build(),
    );
    assert_eq!(session.max_output_bytes(), Some(8));
    assert!(session.output_budget().is_some(), "output budget is configured");
    assert!(
        session.value_budget().used_nodes().is_none(),
        "value budget has no node limit"
    );

    let mut value = JsonValueLimits::<JsonResource, usize>::new().budget();
    let session = JsonEncodeSession::borrowing_value(&mut value);
    assert_eq!(session.max_output_bytes(), None);
    assert!(session.output_budget().is_none(), "output budget is unconfigured");
}

/// Verifies that a session borrowing output retains accepted output when its
/// value attempt is dropped.
#[test]
fn test_encode_session_borrowing_output_keeps_charge_after_attempt_drop() {
    let mut output = ResourceBudget::new(JsonResource::OutputBytes, 3_usize);
    let mut value = JsonValueLimits::<JsonResource, usize>::builder()
        .max_nodes(2)
        .build()
        .budget();
    {
        let mut session = JsonEncodeSession::borrowing_output(&mut output, &mut value);
        let mut attempt = session.begin_value();
        attempt.try_consume_output_bytes(3).expect("output fits");
        attempt
            .try_admit(JsonMeasurement::Null { depth: 1 })
            .expect("value fits");
    }
    assert_eq!(output.used(), 3);
    assert_eq!(value.used_nodes(), Some(0));
}

/// Verifies that an output error leaves both output and the staged value state
/// unchanged.
#[test]
fn test_encode_attempt_output_error_is_atomic() {
    let mut session = JsonEncodeSession::from_limits(
        JsonEncodeLimits::<JsonResource, usize>::builder()
            .max_output_bytes(2)
            .max_nodes(1)
            .build(),
    );
    {
        let mut attempt = session.begin_value();
        assert!(
            attempt.try_consume_output_bytes(3).is_err(),
            "output charge exceeds the configured limit"
        );
        assert_eq!(attempt.output_budget().expect("configured output").used(), 0);
        attempt
            .try_admit(JsonMeasurement::Null { depth: 1 })
            .expect("value fits");
    }
    assert_eq!(session.value_budget().used_nodes(), Some(0));
}

/// Verifies that unwinding drops an encode attempt without publishing its
/// value state while preserving already accepted output.
#[test]
fn test_encode_attempt_panic_keeps_output_and_rolls_back_value() {
    let mut session = JsonEncodeSession::from_limits(
        JsonEncodeLimits::<JsonResource, usize>::builder()
            .max_output_bytes(3)
            .max_nodes(1)
            .build(),
    );
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut attempt = session.begin_value();
        attempt.try_consume_output_bytes(3).expect("output fits");
        attempt
            .try_admit(JsonMeasurement::Null { depth: 1 })
            .expect("value fits");
        panic!("abort encode after accounting");
    }));
    assert!(result.is_err(), "encoding attempt panic is caught");
    assert_eq!(session.output_budget().expect("configured output").used(), 3);
    assert_eq!(session.value_budget().used_nodes(), Some(0));
}
