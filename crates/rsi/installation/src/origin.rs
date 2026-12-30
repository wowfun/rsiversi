use crate::{Layout, Result, error, filesystem as fs};
use rsi_service_lifecycle::InstallationOrigin;
use std::path::Path;

/// Admits the running executable from its own installation prefix.
pub fn current() -> Result<Option<InstallationOrigin>> {
    for_executable(&std::env::current_exe()?)
}

/// Verifies the core only when its fixed layout has an installation record.
pub fn for_executable(executable: &Path) -> Result<Option<InstallationOrigin>> {
    if executable
        .file_name()
        .is_none_or(|name| name != crate::record::CORE)
    {
        return Ok(None);
    }
    let Some(bin) = executable
        .parent()
        .filter(|dir| dir.file_name().is_some_and(|name| name == "bin"))
    else {
        return Ok(None);
    };
    let layout = Layout::new(
        bin.parent()
            .ok_or_else(|| error("missing installation prefix"))?,
    )?;
    let Some(record) = layout.record()? else {
        return Ok(None);
    };
    let bin_dir = rsi_files_native_fs::open_absolute_directory_no_follow(&layout.bin)?;
    if fs::digest(&bin_dir, crate::record::CORE)? != Some(record.core) {
        return Err(error("installation origin does not match this executable"));
    }
    let origin = InstallationOrigin {
        id: record.id,
        prefix: record.prefix,
    };
    origin.validate().map_err(error)?;
    Ok(Some(origin))
}

/// Share the launcher's already verified canonical prefix with Local providers.
pub fn installation_root() -> Option<std::sync::Arc<Path>> {
    rsi_service_lifecycle::installation_origin().map(|origin| origin.prefix.as_path().into())
}
