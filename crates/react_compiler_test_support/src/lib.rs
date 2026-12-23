//! Shared integration tests. Only the frontend adapters know how to parse and compile.
pub mod fixture;

#[cfg(feature = "suite")]
pub mod allocations;
#[cfg(feature = "suite")]
pub mod pipeline;
#[cfg(feature = "suite")]
pub mod snapshot;
#[cfg(feature = "suite")]
pub mod transform;

#[cfg(feature = "suite")]
/// Register each shared case separately so libtest filters work for both frontends.
#[doc(hidden)]
#[macro_export]
macro_rules! register_tests {
    ($module:ident, $adapter:path, $($case:ident),+ $(,)?) => {
        $(
            #[test]
            fn $case() {
                $crate::$module::$case($adapter);
            }
        )+
    };
}
