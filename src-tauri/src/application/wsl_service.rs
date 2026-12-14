use crate::{
    domain::{
        CommandError,
        wsl::{WslDiscoveryView, WslPathPreviewRequest, WslPathPreviewView},
    },
    platform::wsl,
};

pub struct WslService;

impl WslService {
    pub fn discover() -> Result<WslDiscoveryView, CommandError> {
        Ok(wsl::discover())
    }

    pub fn preview_path(
        request: &WslPathPreviewRequest,
    ) -> Result<WslPathPreviewView, CommandError> {
        request.validate()?;
        Ok(wsl::preview_path(request))
    }
}
