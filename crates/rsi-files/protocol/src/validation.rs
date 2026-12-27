use crate::{
    DirectoryPage, FileKind, FilePage, FilesError, MAXIMUM_DIRECTORY_ENTRIES,
    MAXIMUM_DIRECTORY_PAGE_BYTES, MAXIMUM_DIRECTORY_PAGE_ENTRIES, MAXIMUM_FILE_PAGE_BYTES,
    OpenedFile, RelativePath, Result,
};
impl OpenedFile {
    /// Validates untrusted opened metadata against the exact admitted request.
    pub fn validate_for(&self, path: &RelativePath, kind: FileKind) -> Result<()> {
        if &self.path != path
            || self.kind != kind
            || self.version.as_ref().is_some_and(|version| {
                kind != FileKind::File
                    || version.is_empty()
                    || version.len() > 160
                    || !version
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() || byte == b':')
            })
            || (kind == FileKind::Directory && self.executable)
            || (kind == FileKind::Directory && self.length > MAXIMUM_DIRECTORY_ENTRIES as u64)
        {
            return Err(FilesError::Invalid);
        }
        Ok(())
    }
}
impl FilePage {
    /// Validates exact bytes and coordinates before publishing a remote file page.
    pub fn validate_for(&self, file: &OpenedFile, offset: u64, maximum: usize) -> Result<()> {
        if file.kind != FileKind::File || self.total != file.length {
            return Err(FilesError::Invalid);
        }
        self.validate_range(offset, maximum)
    }
    pub(crate) fn validate_range(&self, offset: u64, maximum: usize) -> Result<()> {
        if offset > self.total || !(1..=MAXIMUM_FILE_PAGE_BYTES).contains(&maximum) {
            return Err(FilesError::Invalid);
        }
        let count = usize::try_from((self.total - offset).min(maximum as u64))
            .map_err(|_| FilesError::Invalid)?;
        if self.offset != offset || self.bytes.len() != count {
            return Err(FilesError::Invalid);
        }
        Ok(())
    }
}
impl DirectoryPage {
    /// Validates bounded, ordered immediate children of the exact opened directory.
    pub fn validate_for(&self, file: &OpenedFile, offset: usize, maximum: usize) -> Result<()> {
        if file.kind != FileKind::Directory || self.total as u64 != file.length {
            return Err(FilesError::Invalid);
        }
        self.validate_range(&file.path, offset, maximum)
    }
    pub(crate) fn validate_range(
        &self,
        path: &RelativePath,
        offset: usize,
        maximum: usize,
    ) -> Result<()> {
        if self.total > MAXIMUM_DIRECTORY_ENTRIES
            || offset > self.total
            || !(1..=MAXIMUM_DIRECTORY_PAGE_ENTRIES).contains(&maximum)
            || self.offset != offset
            || self.entries.len() > maximum
            || offset
                .checked_add(self.entries.len())
                .is_none_or(|end| end > self.total)
            || (offset < self.total && self.entries.is_empty())
            || !self
                .entries
                .windows(2)
                .all(|entries| entries[0].path < entries[1].path)
        {
            return Err(FilesError::Invalid);
        }
        let mut bytes = Self::JSON_ENVELOPE_BYTES;
        for entry in &self.entries {
            let mut parts = entry.path.as_bytes().rsplitn(2, |byte| *byte == b'/');
            let name = parts.next().unwrap_or_default();
            if name.is_empty()
                || parts.next().unwrap_or_default() != path.as_bytes()
                || entry.name != String::from_utf8_lossy(name)
            {
                return Err(FilesError::Invalid);
            }
            bytes += crate::DirectoryEntry::maximum_json_bytes(&entry.path, &entry.name);
        }
        if bytes > MAXIMUM_DIRECTORY_PAGE_BYTES
            && rsi_api_protocol::measure_json(self, MAXIMUM_DIRECTORY_PAGE_BYTES).is_err()
        {
            return Err(FilesError::Invalid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DirectoryEntry;

    fn entry(parent: &RelativePath, name: &[u8]) -> DirectoryEntry {
        DirectoryEntry {
            name: String::from_utf8_lossy(name).into_owned(),
            path: parent.join(name).unwrap(),
            kind: Some(FileKind::File),
        }
    }

    #[test]
    fn directory_membership_uses_exact_parent_bytes_and_display_names() {
        let root = RelativePath::default();
        let parent = root.join(b"docs").unwrap();
        let mut page = DirectoryPage {
            offset: 0,
            total: 1,
            entries: vec![entry(&parent, b"\xff")],
        };
        assert!(page.validate_range(&parent, 0, 1).is_ok());
        assert!(page.validate_range(&root, 0, 1).is_err());
        assert!(
            page.validate_range(&root.join(b"doc").unwrap(), 0, 1)
                .is_err()
        );
        page.entries[0].name = "different".into();
        assert!(page.validate_range(&parent, 0, 1).is_err());
        page.entries[0].name.clear();
        page.entries[0].path = root.clone();
        assert!(page.validate_range(&root, 0, 1).is_err());
    }

    #[test]
    fn directory_page_accepts_the_exact_wire_limit_and_rejects_one_more_byte() {
        let root = RelativePath::default();
        let mut page = DirectoryPage {
            offset: 0,
            total: 2,
            entries: vec![entry(&root, &vec![b'a'; 12_000]), entry(&root, b"b")],
        };
        let remaining = MAXIMUM_DIRECTORY_PAGE_BYTES - serde_json::to_vec(&page).unwrap().len();
        // One ASCII byte adds two hex digits and one label byte. A quote adds one JSON escape.
        let mut name = vec![b'b'; 1 + remaining / 3];
        for extra in 0..=1 {
            name[1..1 + remaining % 3 + extra].fill(b'"');
            page.entries[1] = entry(&root, &name);
            assert_eq!(
                serde_json::to_vec(&page).unwrap().len(),
                MAXIMUM_DIRECTORY_PAGE_BYTES + extra
            );
            assert_eq!(page.validate_range(&root, 0, 2).is_ok(), extra == 0);
        }
    }
}
