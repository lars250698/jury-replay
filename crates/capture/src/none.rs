//! Systems without a capture backend: no devices.

use std::sync::Arc;

use crate::{DeviceInfo, Error, Mode, Shared};

pub(crate) struct Inner;

impl Inner {
    pub(crate) fn check(&self) -> Result<(), Error> {
        Ok(())
    }
}

pub(crate) fn devices() -> Vec<DeviceInfo> {
    Vec::new()
}

pub(crate) fn open(_id: &str, _shared: Arc<Shared>) -> Result<(Inner, Mode), Error> {
    Err(Error::NotConnected)
}
