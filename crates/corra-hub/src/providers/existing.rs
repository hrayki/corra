use async_trait::async_trait;

use super::{Description, Provider};

pub struct Existing;

#[async_trait]
impl Provider for Existing {
    fn name(&self) -> &'static str {
        corra_proto::EXISTING_PROVIDER
    }

    fn describe(&self) -> Description {
        Description {
            label: corra_proto::EXISTING_LABEL,
            about: corra_proto::EXISTING_ABOUT,
            keys_url: None,
            credentials: &[],
            kinds: vec![],
            listed: true,
        }
    }

    fn creates_machines(&self) -> bool {
        false
    }
}
