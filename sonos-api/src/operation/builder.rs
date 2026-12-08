//! Operation builder pattern for fluent operation construction
//!
//! This module provides the builder pattern for constructing UPnP operations
//! with a validation level.

use super::{UPnPOperation, Validate, ValidationError, ValidationLevel};
use std::marker::PhantomData;

/// Builder for constructing UPnP operations with configuration
///
/// The OperationBuilder allows for fluent construction of operations with
/// a validation level.
///
/// # Type Parameters
/// * `Op` - The UPnP operation type being built
pub struct OperationBuilder<Op: UPnPOperation> {
    request: Op::Request,
    validation: ValidationLevel,
    _phantom: PhantomData<Op>,
}

impl<Op: UPnPOperation> OperationBuilder<Op> {
    /// Create a new operation builder with the given request
    ///
    /// # Arguments
    /// * `request` - The typed request data for the operation
    ///
    /// # Returns
    /// A new operation builder with default configuration
    pub fn new(request: Op::Request) -> Self {
        Self {
            request,
            validation: ValidationLevel::default(),
            _phantom: PhantomData,
        }
    }

    /// Set the validation level for the operation
    ///
    /// # Arguments
    /// * `level` - The validation level to use
    ///
    /// # Returns
    /// The builder for method chaining
    pub fn with_validation(mut self, level: ValidationLevel) -> Self {
        self.validation = level;
        self
    }

    /// Build the final composable operation
    ///
    /// This validates the request according to the configured validation level
    /// and creates a ComposableOperation ready for execution.
    ///
    /// # Returns
    /// A ComposableOperation or a validation error
    pub fn build(self) -> Result<ComposableOperation<Op>, ValidationError> {
        // Validate the request according to the configured level
        self.request.validate(self.validation)?;

        Ok(ComposableOperation {
            request: self.request,
            _phantom: PhantomData,
        })
    }
}

/// A composable operation ready for execution
///
/// This represents a fully configured UPnP operation, ready to pass to
/// `SonosClient::execute_enhanced`.
///
/// # Type Parameters
/// * `Op` - The UPnP operation type
pub struct ComposableOperation<Op: UPnPOperation> {
    request: Op::Request,
    _phantom: PhantomData<Op>,
}

impl<Op: UPnPOperation> ComposableOperation<Op> {
    /// The request data, for tests that check what a builder function produced.
    #[cfg(test)]
    pub(crate) fn request(&self) -> &Op::Request {
        &self.request
    }

    /// The SOAP action, for tests that check which operation a builder function produced.
    #[cfg(test)]
    pub(crate) fn action(&self) -> &'static str {
        Op::ACTION
    }

    /// Build the SOAP payload for this operation
    ///
    /// # Returns
    /// The XML payload string or a validation error
    pub fn build_payload(&self) -> Result<String, ValidationError> {
        Op::build_payload(&self.request)
    }

    /// Parse a response for this operation
    ///
    /// # Arguments
    /// * `xml` - The raw SOAP response body
    ///
    /// # Returns
    /// The parsed response or an API error
    pub fn parse_response(&self, xml: &str) -> Result<Op::Response, crate::error::ApiError> {
        Op::parse_response(xml)
    }
}

impl<Op: UPnPOperation> std::fmt::Debug for ComposableOperation<Op> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposableOperation")
            .field("service", &Op::SERVICE.name())
            .field("action", &Op::ACTION)
            .finish()
    }
}

impl<Op: UPnPOperation> Clone for ComposableOperation<Op>
where
    Op::Request: Clone,
{
    fn clone(&self) -> Self {
        Self {
            request: self.request.clone(),
            _phantom: PhantomData,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::{Validate, ValidationError, ValidationLevel};
    use crate::service::Service;
    use serde::{Deserialize, Serialize};

    // Mock types for testing
    #[derive(Serialize, Clone, Debug, PartialEq)]
    struct TestRequest {
        value: i32,
    }

    impl Validate for TestRequest {
        fn validate_basic(&self) -> Result<(), ValidationError> {
            if self.value < 0 || self.value > 100 {
                Err(ValidationError::range_error("value", 0, 100, self.value))
            } else {
                Ok(())
            }
        }
    }

    #[derive(Deserialize, Debug, PartialEq)]
    struct TestResponse {
        result: String,
    }

    struct TestOperation;

    impl UPnPOperation for TestOperation {
        type Request = TestRequest;
        type Response = TestResponse;

        const SERVICE: Service = Service::AVTransport;
        const ACTION: &'static str = "TestAction";

        fn build_payload(request: &Self::Request) -> Result<String, ValidationError> {
            request.validate(ValidationLevel::Basic)?;
            Ok(format!(
                "<TestRequest><Value>{}</Value></TestRequest>",
                request.value
            ))
        }

        fn parse_response(xml: &str) -> Result<Self::Response, crate::error::ApiError> {
            Ok(TestResponse {
                result: crate::operation::response_text(xml, "Result")
                    .unwrap_or_else(|| "default".to_string()),
            })
        }
    }

    #[test]
    fn test_operation_builder_build_success() {
        let request = TestRequest { value: 50 };
        let operation = OperationBuilder::<TestOperation>::new(request)
            .with_validation(ValidationLevel::Basic)
            .build()
            .expect("Should build successfully");

        assert_eq!(operation.request().value, 50);
        assert_eq!(operation.action(), "TestAction");
    }

    #[test]
    fn test_operation_builder_build_validation_error() {
        let request = TestRequest { value: 150 }; // Invalid value
        let result = OperationBuilder::<TestOperation>::new(request)
            .with_validation(ValidationLevel::Basic)
            .build();

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("150"));
    }

    #[test]
    fn test_composable_operation_build_payload() {
        let request = TestRequest { value: 42 };
        let operation = OperationBuilder::<TestOperation>::new(request)
            .build()
            .expect("Should build successfully");

        let payload = operation.build_payload().expect("Should build payload");
        assert!(payload.contains("<Value>42</Value>"));
    }

    #[test]
    fn test_composable_operation_debug() {
        let request = TestRequest { value: 42 };
        let operation = OperationBuilder::<TestOperation>::new(request)
            .build()
            .expect("Should build successfully");

        let debug_str = format!("{operation:?}");
        assert!(debug_str.contains("TestAction"));
        assert!(debug_str.contains("AVTransport"));
    }

    #[test]
    fn test_composable_operation_clone() {
        let request = TestRequest { value: 42 };
        let operation = OperationBuilder::<TestOperation>::new(request)
            .build()
            .expect("Should build successfully");

        let cloned = operation.clone();
        assert_eq!(operation.request().value, cloned.request().value);
    }
}
