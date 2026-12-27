use crate::{profile::Profile, usage::Usage};
use std::sync::Arc;
#[cfg(windows)]
pub mod runtime;
#[derive(Clone)]
pub struct Hub {
    pub profile: Arc<Profile>,
    pub usage: Arc<Usage>,
}
