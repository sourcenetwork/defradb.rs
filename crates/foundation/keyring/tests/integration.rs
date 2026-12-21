#[path = "integration/file_tests.rs"]
mod file_tests;
#[path = "integration/integration_tests.rs"]
mod integration_tests;
#[path = "integration/jwe_compat_tests.rs"]
mod jwe_compat_tests;
#[path = "integration/signer_tests.rs"]
mod signer_tests;
#[cfg(feature = "system")]
#[path = "integration/system_tests.rs"]
mod system_tests;
#[cfg(target_os = "linux")]
#[path = "integration/systemd_creds_tests.rs"]
mod systemd_creds_tests;
