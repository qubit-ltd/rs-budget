// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Transactional admission for one complete JSON value.

use super::JsonValueBudget;
use super::internal::JsonValueState;
use super::internal::PreparedJsonAdmission;
use crate::ResourceLimit;
use crate::json::JsonContainerKind;
use crate::json::JsonMeasurement;
use crate::resource::InsufficientBudgetError;
use crate::resource::MeasuredBudgetError;
use crate::resource::ResourceQuantity;

/// A transaction that stages JSON-value accounting until explicitly committed.
///
/// Dropping this value, including during unwinding, discards its fixed-size
/// working state and leaves the target budget's committed state unchanged.
/// A failed admission changes neither the working nor committed state and
/// permanently poisons the transaction. Every later admission returns the
/// first error, and [`Self::commit`] returns that error without publishing any
/// staged state. Returning an admission error with `?` therefore drops the
/// transaction and publishes none of its staged state.
/// Only dimensions with configured limits are converted and checked; an
/// unconfigured dimension skips conversion. Successful node admissions update
/// the transaction's working snapshot and become visible in the target budget
/// only after [`Self::commit`] succeeds.
///
/// # Type Parameters
///
/// * `R` - Caller-defined resource identity retained by limits and errors.
/// * `Q` - Exact unsigned quantity used for measurements and accounting.
///
/// # Examples
///
/// ```
/// use qubit_budget::json::JsonMeasurement;
/// use qubit_budget::json::JsonValueLimits;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut budget = JsonValueLimits::builder().max_nodes(1_usize).budget();
/// let mut transaction = budget.transaction();
/// transaction.try_admit(JsonMeasurement::Null { depth: 1 }).expect("null should fit");
/// transaction.commit()?;
/// assert_eq!(budget.used_nodes(), Some(1));
/// # Ok(()) }
/// ```
///
/// Usage queries include previously committed usage as well as admissions
/// staged by the current transaction. Dropping a transaction discards only
/// its staged admissions:
///
/// ```
/// use qubit_budget::json::JsonMeasurement;
/// use qubit_budget::json::JsonResource;
/// use qubit_budget::json::JsonValueLimits;
///
/// let mut budget = JsonValueLimits::<JsonResource, usize>::builder()
///     .max_nodes(8)
///     .max_payload_bytes(16)
///     .build()
///     .budget();
/// {
///     let mut transaction = budget.transaction();
///     transaction.try_admit(JsonMeasurement::String { depth: 1, bytes: 2 })
///         .expect("first string should fit");
///     transaction.commit().expect("first transaction should commit");
/// }
/// {
///     let mut transaction = budget.transaction();
///     assert_eq!((transaction.used_nodes(), transaction.used_payload_bytes()), (Some(1), Some(2)));
///     transaction.try_admit(JsonMeasurement::String { depth: 1, bytes: 3 })
///         .expect("second string should fit");
///     assert_eq!((transaction.used_nodes(), transaction.used_payload_bytes()), (Some(2), Some(5)));
/// }
/// assert_eq!((budget.used_nodes(), budget.used_payload_bytes()), (Some(1), Some(2)));
/// ```
pub struct JsonValueTransaction<'a, R, Q>
where
    Q: ResourceQuantity,
{
    /// Budget that receives the staged state if [`Self::commit`] is called.
    target: &'a mut JsonValueBudget<R, Q>,
    /// Fixed-size state changed by successful staged admissions.
    working: JsonValueState<Q>,
    /// First admission failure, retained to prevent partial publication.
    failure: Option<MeasuredBudgetError<R, Q>>,
}

impl<'a, R, Q> JsonValueTransaction<'a, R, Q>
where
    R: Clone,
    Q: ResourceQuantity,
{
    /// Creates a transaction using a snapshot of `target`'s committed state.
    ///
    /// # Parameters
    ///
    /// * `target` - Mutable accounting state updated by the operation.
    ///
    /// # Returns
    ///
    /// Creates a transaction using a snapshot of `target`'s committed state.
    #[must_use = "the transaction must be committed or dropped intentionally"]
    #[inline]
    pub(super) const fn new(target: &'a mut JsonValueBudget<R, Q>) -> Self {
        Self {
            working: target.state,
            failure: None,
            target,
        }
    }

    /// Indicates whether this transaction enforces any JSON-value limit.
    ///
    /// # Returns
    ///
    /// Returns `true` when at least one point or cumulative value limit is
    /// configured on the target budget.
    #[must_use]
    #[inline]
    pub const fn has_limits(&self) -> bool {
        self.target.limits().has_limits()
    }

    /// Stages one native JSON measurement when all applicable limits allow it.
    ///
    /// Only dimensions with configured limits are converted and checked.
    /// Point limits are checked before cumulative node and payload capacity.
    /// Within cumulative accounting, node capacity is checked before payload.
    /// Successful node admissions update this transaction's working snapshot;
    /// [`Self::commit`] publishes that snapshot to the target budget.
    ///
    /// Returns a quantity conversion, point-limit, or cumulative-budget error
    /// with its configured resource identity. Any error leaves this
    /// transaction's working state unchanged, poisons the transaction, and
    /// does not affect the committed budget. Later admissions and `commit`
    /// return the first error. Dropping the transaction without committing
    /// discards successful staged node admissions.
    ///
    /// # Parameters
    ///
    /// * `measurement` - Native JSON measurement to convert or admit.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the operation completes successfully.
    ///
    /// # Errors
    ///
    /// Returns [`MeasuredBudgetError`] when a native measurement cannot fit `Q`
    /// or a configured limit rejects it.
    pub fn try_admit(&mut self, measurement: JsonMeasurement) -> Result<(), MeasuredBudgetError<R, Q>> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        match self.prepare_admission(measurement) {
            Ok(prepared) => {
                self.apply(prepared);
                Ok(())
            }
            Err(error) => {
                self.failure = Some(error.clone());
                Err(error)
            }
        }
    }

    /// Checks whether a measurement fits this transaction without staging it.
    ///
    /// The preview uses all previously staged usage. A rejected preview poisons
    /// the transaction with its first error, just like [`Self::try_admit`].
    ///
    /// # Parameters
    ///
    /// * `measurement` - Native JSON measurement to convert and check.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the measurement fits the current staged capacity.
    ///
    /// # Errors
    ///
    /// Returns [`MeasuredBudgetError`] when conversion, a point limit, or
    /// cumulative node or payload capacity rejects the measurement.
    pub fn check_admit(&mut self, measurement: JsonMeasurement) -> Result<(), MeasuredBudgetError<R, Q>> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        match self.prepare_admission(measurement) {
            Ok(_) => Ok(()),
            Err(error) => {
                self.failure = Some(error.clone());
                Err(error)
            }
        }
    }

    /// Stages admission of a container before traversing its children.
    ///
    /// This checks the container depth and consumes its node immediately;
    /// child-count limits remain enforceable through
    /// [`Self::check_container_count`].
    ///
    /// # Parameters
    ///
    /// * `kind` - JSON container kind whose depth and node admission is staged.
    /// * `depth` - Root-inclusive nesting depth to validate.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the operation completes successfully.
    ///
    /// # Errors
    ///
    /// Returns [`MeasuredBudgetError`] when a native measurement cannot fit `Q`
    /// or a configured limit rejects it.
    pub fn try_enter_container(
        &mut self,
        kind: JsonContainerKind,
        depth: usize,
    ) -> Result<(), MeasuredBudgetError<R, Q>> {
        let measurement = match kind {
            JsonContainerKind::Sequence => JsonMeasurement::Array { depth, items: 0 },
            JsonContainerKind::Map => JsonMeasurement::Object { depth, entries: 0 },
        };
        self.try_admit(measurement)
    }

    /// Checks one prospective JSON container count without changing staged
    /// accounting.
    ///
    /// # Parameters
    ///
    /// * `kind` - Container dimension whose point limit is checked.
    /// * `prospective` - Number of direct children that would be present after
    ///   the next child is entered.
    ///
    /// The caller must check the count before each direct child; `commit` does
    /// not infer a container's child count. An unconfigured container-count
    /// dimension skips conversion of `prospective`.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the operation completes successfully.
    ///
    /// # Errors
    ///
    /// Returns a quantity conversion error when `prospective` cannot be
    /// represented by `Q`, or a point-limit error when the configured limit
    /// for `kind` rejects it. The first failure poisons the transaction.
    pub fn check_container_count(
        &mut self,
        kind: JsonContainerKind,
        prospective: usize,
    ) -> Result<(), MeasuredBudgetError<R, Q>> {
        let limit = match kind {
            JsonContainerKind::Sequence => self.target.limits().structure_limits().sequence_items_limit(),
            JsonContainerKind::Map => self.target.limits().structure_limits().map_entries_limit(),
        };
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        let result = self.check_container_items(prospective, limit);
        if let Err(error) = &result {
            self.failure = Some(error.clone());
        }
        result
    }

    /// Publishes every successful staged admission to the target budget.
    ///
    /// Consumes this transaction. Dropping an uncommitted transaction has no
    /// effect on the target budget.
    ///
    /// # Returns
    ///
    /// `Ok(())` after publishing an active transaction.
    ///
    /// # Errors
    ///
    /// Returns the first retained admission error when the transaction is
    /// poisoned. No staged state is published.
    pub fn commit(self) -> Result<(), MeasuredBudgetError<R, Q>> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        self.target.state = self.working;
        Ok(())
    }

    /// Returns total node usage, including previously committed usage and
    /// successful admissions staged by this transaction. This is not the
    /// usage delta of the current transaction.
    ///
    /// # Returns
    ///
    /// `Some` contains total node usage when the cumulative node limit is
    /// configured; `None` means node accounting is not configured.
    #[inline]
    pub fn used_nodes(&self) -> Option<Q> {
        self.working
            .remaining_nodes()
            .zip(self.target.limits().max_nodes())
            .map(|(remaining, maximum)| maximum - remaining)
    }

    /// Returns the node capacity remaining after this transaction's staged
    /// admissions.
    ///
    /// # Returns
    ///
    /// `Some` contains remaining node capacity when configured; `None` means
    /// node accounting is not configured.
    #[inline]
    pub const fn remaining_nodes(&self) -> Option<Q> {
        self.working.remaining_nodes()
    }

    /// Returns total payload-byte usage, including previously committed usage
    /// and successful admissions staged by this transaction. This is not the
    /// usage delta of the current transaction.
    ///
    /// # Returns
    ///
    /// `Some` contains total payload-byte usage when the cumulative payload
    /// limit is configured; `None` means payload accounting is not configured.
    #[inline]
    pub fn used_payload_bytes(&self) -> Option<Q> {
        self.working
            .remaining_payload_bytes()
            .zip(self.target.limits().max_payload_bytes())
            .map(|(remaining, maximum)| maximum - remaining)
    }

    /// Returns the payload capacity remaining after this transaction's staged
    /// admissions.
    ///
    /// # Returns
    ///
    /// `Some` contains remaining payload capacity when configured; `None` means
    /// payload accounting is not configured.
    #[inline]
    pub const fn remaining_payload_bytes(&self) -> Option<Q> {
        self.working.remaining_payload_bytes()
    }

    /// Checks cumulative capacity for an event without changing working state.
    ///
    /// # Parameters
    ///
    /// * `prepared` - Converted event whose cumulative cost is checked.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the operation completes successfully.
    ///
    /// # Errors
    ///
    /// Returns [`MeasuredBudgetError::Budget`] when the staged node or payload
    /// capacity cannot accommodate the event.
    fn check_cumulative(&self, prepared: PreparedJsonAdmission<Q>) -> Result<(), MeasuredBudgetError<R, Q>> {
        let (node, payload_bytes) = cumulative_cost(prepared);
        if node {
            self.check_nodes()?;
        }
        self.check_payload(payload_bytes)
    }

    /// Converts a native measurement, checks its point limit, then verifies
    /// its cumulative cost against the current working state without mutating
    /// that state.
    ///
    /// # Parameters
    ///
    /// * `measurement` - Native JSON measurement to convert and check.
    fn prepare_admission(
        &self,
        measurement: JsonMeasurement,
    ) -> Result<PreparedJsonAdmission<Q>, MeasuredBudgetError<R, Q>> {
        let prepared = PreparedJsonAdmission::prepare(self.target.limits(), measurement)?;
        prepared.check_point(self.target.limits())?;
        self.check_cumulative(prepared)?;
        Ok(prepared)
    }

    /// Converts and checks one prospective container count without mutation.
    ///
    /// # Parameters
    ///
    /// * `amount` - Prospective number of direct container children.
    /// * `limit` - Optional point limit for that container dimension.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the operation completes successfully.
    ///
    /// # Errors
    ///
    /// Returns [`MeasuredBudgetError::Quantity`] when `amount` cannot be
    /// represented by `Q`, or [`MeasuredBudgetError::Budget`] when it exceeds
    /// the configured point limit.
    fn check_container_items(
        &self,
        amount: usize,
        limit: Option<&ResourceLimit<R, Q>>,
    ) -> Result<(), MeasuredBudgetError<R, Q>> {
        let Some(limit) = limit else {
            return Ok(());
        };
        let amount = Q::try_from_usize(amount)
            .map_err(|source| MeasuredBudgetError::quantity(limit.resource().clone(), source))?;
        limit.check(amount).map_err(MeasuredBudgetError::from)
    }

    /// Checks the configured node budget for one additional value node.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the operation completes successfully.
    ///
    /// # Errors
    ///
    /// Returns [`MeasuredBudgetError::Budget`] when the configured node budget
    /// has no remaining unit.
    fn check_nodes(&self) -> Result<(), MeasuredBudgetError<R, Q>> {
        let Some(remaining) = self.working.remaining_nodes() else {
            return Ok(());
        };
        if Q::ONE <= remaining {
            return Ok(());
        }
        let Some(limit) = self.target.limits().structure_limits().nodes_limit() else {
            return Ok(());
        };
        Err(InsufficientBudgetError {
            resource: limit.resource().clone(),
            limit: limit.maximum(),
            remaining,
            requested: Q::ONE,
        }
        .into())
    }

    /// Checks the configured payload budget for one event without mutation.
    ///
    /// # Parameters
    ///
    /// * `payload_bytes` - Converted payload cost of the event.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the operation completes successfully.
    ///
    /// # Errors
    ///
    /// Returns [`MeasuredBudgetError::Budget`] when the configured payload
    /// budget has insufficient remaining capacity.
    fn check_payload(&self, payload_bytes: Q) -> Result<(), MeasuredBudgetError<R, Q>> {
        let Some(remaining) = self.working.remaining_payload_bytes() else {
            return Ok(());
        };
        if payload_bytes <= remaining {
            return Ok(());
        }
        let Some(limit) = self.target.limits().payload_bytes_limit() else {
            return Ok(());
        };
        Err(InsufficientBudgetError {
            resource: limit.resource().clone(),
            limit: limit.maximum(),
            remaining,
            requested: payload_bytes,
        }
        .into())
    }

    /// Applies a previously checked event to the fixed-size working state.
    ///
    /// # Parameters
    ///
    /// * `prepared` - Previously validated event to apply to working state.
    fn apply(&mut self, prepared: PreparedJsonAdmission<Q>) {
        let (node, payload_bytes) = cumulative_cost(prepared);
        self.working.apply(node, payload_bytes);
    }
}

/// Returns whether a prepared JSON event consumes one node and its payload
/// byte cost.
///
/// # Type Parameters
///
/// * `Q` - Exact unsigned quantity used for measurements and accounting.
///
/// # Parameters
///
/// * `prepared` - Converted event whose node and payload costs are extracted.
///
/// # Returns
///
/// The boolean indicates node consumption; the quantity is the payload byte
/// cost, which is zero for events without payload bytes.
#[inline]
#[must_use]
fn cumulative_cost<Q>(prepared: PreparedJsonAdmission<Q>) -> (bool, Q)
where
    Q: ResourceQuantity,
{
    match prepared {
        PreparedJsonAdmission::Null { .. }
        | PreparedJsonAdmission::Boolean { .. }
        | PreparedJsonAdmission::Array { .. }
        | PreparedJsonAdmission::Object { .. } => (true, Q::ZERO),
        PreparedJsonAdmission::String { bytes, .. } | PreparedJsonAdmission::Number { bytes, .. } => (true, bytes),
        PreparedJsonAdmission::Key { bytes } => (false, bytes),
    }
}
