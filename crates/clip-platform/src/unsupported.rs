//! Portable commands can run without linking a desktop implementation.
use super::*;
use std::{convert::Infallible, path::Path};

pub struct Unsupported;

impl Platform for Unsupported {
    const CAPABILITIES: PlatformCapabilities = PlatformCapabilities::NONE;
    type Instance = Infallible;
    type Daemon = Infallible;

    fn acquire(_: &Path) -> Result<InstanceResult<Self::Instance>> {
        Err(Error::Unsupported)
    }

    fn watch(_: Config) -> Result<Self::Daemon> {
        Err(Error::Unsupported)
    }

    fn probe(_: Option<&Config>) -> Result<Diagnostics> {
        Err(Error::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_backend_never_claims_registration_or_ownership() {
        assert_eq!(Unsupported::CAPABILITIES, PlatformCapabilities::default());
        let config = Config::default();
        assert!(matches!(
            Unsupported::acquire(Path::new(".")),
            Err(Error::Unsupported)
        ));
        assert!(matches!(
            Unsupported::probe(Some(&config)),
            Err(Error::Unsupported)
        ));
        assert!(matches!(
            Unsupported::watch(config),
            Err(Error::Unsupported)
        ));
    }
}
