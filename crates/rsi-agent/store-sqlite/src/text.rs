//! Reject corrupt indexed text while it is still borrowed from `SQLite`.

use rusqlite::{
    Row,
    types::{Type, ValueRef},
};

pub(super) fn borrowed_bytes<'a>(
    row: &'a Row<'_>,
    index: usize,
    limit: usize,
) -> rusqlite::Result<&'a [u8]> {
    limited_bytes(row, index, limit, row.get_ref(index)?)
}

fn limited_bytes<'a>(
    row: &Row<'_>,
    index: usize,
    limit: usize,
    value: ValueRef<'a>,
) -> rusqlite::Result<&'a [u8]> {
    let ValueRef::Text(bytes) = value else {
        return Err(rusqlite::Error::InvalidColumnType(
            index,
            row.as_ref().column_name(index)?.to_owned(),
            value.data_type(),
        ));
    };
    if rsi_counters::observe!(Budgets, bytes.len() > limit) {
        return Err(rusqlite::Error::FromSqlConversionFailure(
            index,
            value.data_type(),
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "indexed text exceeds its byte bound",
            )
            .into(),
        ));
    }
    Ok(bytes)
}

pub(super) fn optional_borrowed_bytes<'a>(
    row: &'a Row<'_>,
    index: usize,
    limit: usize,
) -> rusqlite::Result<Option<&'a [u8]>> {
    match row.get_ref(index)? {
        ValueRef::Null => Ok(None),
        value => limited_bytes(row, index, limit, value).map(Some),
    }
}

pub(super) fn borrowed_text<'a>(
    row: &'a Row<'_>,
    index: usize,
    limit: usize,
) -> rusqlite::Result<&'a str> {
    decoded_text(index, borrowed_bytes(row, index, limit)?)
}

pub(super) fn decoded_text(index: usize, bytes: &[u8]) -> rusqlite::Result<&str> {
    rsi_counters::observe!(Encoding, std::str::from_utf8(bytes))
        .map_err(|error| rusqlite::Error::FromSqlConversionFailure(index, Type::Text, error.into()))
}

pub(super) fn bounded_text(row: &Row<'_>, index: usize, limit: usize) -> rusqlite::Result<String> {
    borrowed_text(row, index, limit).map(str::to_owned)
}

pub(super) fn optional_text(
    row: &Row<'_>,
    index: usize,
    limit: usize,
) -> rusqlite::Result<Option<String>> {
    optional_borrowed_text(row, index, limit).map(|value| value.map(str::to_owned))
}

pub(super) fn optional_borrowed_text<'a>(
    row: &'a Row<'_>,
    index: usize,
    limit: usize,
) -> rusqlite::Result<Option<&'a str>> {
    optional_borrowed_bytes(row, index, limit)?
        .map(|bytes| decoded_text(index, bytes))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_and_required_text_share_the_borrowed_column_checks() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .query_row(
                "SELECT NULL, '树', CAST(x'ff' AS TEXT), x'61', 0",
                [],
                |row| {
                    assert_eq!(optional_borrowed_bytes(row, 0, 0)?, None);
                    assert_eq!(optional_borrowed_text(row, 0, 0)?, None);
                    assert!(matches!(
                        borrowed_text(row, 0, 1),
                        Err(rusqlite::Error::InvalidColumnType(0, _, Type::Null))
                    ));
                    assert_eq!(optional_borrowed_text(row, 1, 3)?, Some("树"));
                    assert!(optional_borrowed_text(row, 1, 2).is_err());
                    assert_eq!(optional_borrowed_bytes(row, 2, 1)?, Some(&[0xff][..]));
                    assert!(matches!(
                        optional_borrowed_text(row, 2, 1),
                        Err(rusqlite::Error::FromSqlConversionFailure(2, Type::Text, _))
                    ));
                    assert!(optional_borrowed_text(row, 3, 1).is_err());
                    assert!(optional_borrowed_text(row, 4, 1).is_err());
                    Ok(())
                },
            )
            .unwrap();
    }

    #[test]
    fn borrowed_boundary_rejects_bytes_types_and_invalid_utf8() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        for sql in [
            "SELECT 42",
            "SELECT x'6162'",
            "SELECT CAST(x'ff' AS TEXT)",
            "SELECT 'éé'",
        ] {
            assert!(
                connection
                    .query_row(sql, [], |row| bounded_text(row, 0, 3))
                    .is_err()
            );
        }
        let oversized = "x".repeat(4 * 1024 * 1024);
        assert!(
            connection
                .query_row("SELECT ?1", [&oversized], |row| {
                    // The check fails in the borrowed layer, before the owning conversion.
                    borrowed_text(row, 0, 256).map(|_| ())
                })
                .is_err()
        );
        assert_eq!(
            connection
                .query_row("SELECT 'é'", [], |row| bounded_text(row, 0, 2))
                .unwrap(),
            "é"
        );
        assert_eq!(
            connection
                .query_row("SELECT NULL", [], |row| optional_text(row, 0, 256))
                .unwrap(),
            None
        );
    }
}
