// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Defines failures converting native measurements or lower bounds into
//! resource quantities.

use crate::resource::QuantityMeasurement;

/// Error returned when an exact native measurement or proven lower bound cannot
/// fit the selected quantity.
///
/// # Examples
///
/// ```
/// use qubit_budget::QuantityConversionError;
/// use qubit_budget::QuantityMeasurement;
///
/// let error = QuantityConversionError::new(QuantityMeasurement::Usize(256), "u8");
/// assert_eq!(error.target(), "u8");
/// ```
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("measurement {measurement} cannot be represented by {target}")]
pub struct QuantityConversionError {
    /// Exact native measurement or proven lower bound retained without
    /// truncation.
    measurement: QuantityMeasurement,
    /// Name of the selected resource quantity type.
    target: &'static str,
}

impl QuantityConversionError {
    /// Creates one quantity representation failure.
    ///
    /// # Parameters
    ///
    /// * `measurement` - Exact native measurement or proven lower bound that
    ///   did not fit.
    /// * `target` - Name of the selected resource quantity type.
    ///
    /// # Returns
    ///
    /// A failure retaining the measurement or lower bound and target type.
    #[inline]
    pub const fn new(measurement: QuantityMeasurement, target: &'static str) -> Self {
        Self {
            measurement,
            target,
        }
    }

    /// Returns the native measurement that could not be represented.
    ///
    /// # Returns
    ///
    /// Returns the native measurement that could not be represented.
    #[must_use]
    #[inline]
    pub const fn measurement(&self) -> QuantityMeasurement {
        self.measurement
    }

    /// Returns the selected resource quantity type name.
    ///
    /// # Returns
    ///
    /// Returns the selected resource quantity type name.
    #[must_use]
    #[inline]
    pub const fn target(&self) -> &'static str {
        self.target
    }
}
