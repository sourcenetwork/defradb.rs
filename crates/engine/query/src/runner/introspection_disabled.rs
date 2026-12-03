//! The browser build keeps query execution but omits GraphQL schema
//! introspection and the async-graphql dependency that implements it.

pub(crate) mod cache {
    /// Compatibility cache for runners built without introspection.
    #[allow(dead_code)]
    pub(crate) struct IntrospectionSchemaCache {
        enabled: bool,
    }

    impl IntrospectionSchemaCache {
        pub(crate) fn new(enabled: bool) -> Self {
            Self { enabled }
        }

        #[allow(dead_code)]
        pub(crate) fn enabled(&self) -> bool {
            self.enabled
        }

        #[cfg(test)]
        #[allow(dead_code)]
        pub(crate) fn build_count(&self) -> u64 {
            0
        }
    }

    impl Default for IntrospectionSchemaCache {
        fn default() -> Self {
            Self::new(true)
        }
    }
}
