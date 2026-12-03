use crate::{Layout, Result, error};
use rsi_service_host::InstallationOrigin;
use std::path::Path;

/// Admits the running executable from its own installation prefix.
pub fn current() -> Result<Option<InstallationOrigin>> {
    for_executable(&std::env::current_exe()?)
}

/// Resolves the installation that recorded this executable via O(1) layout metadata.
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
    let meta = std::fs::symlink_metadata(executable)?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(error(
            "installed core executable must be a nonempty regular file",
        ));
    }
    let origin = InstallationOrigin {
        id: record.id,
        prefix: record.prefix,
    };
    origin.validate().map_err(error)?;
    Ok(Some(origin))
}
