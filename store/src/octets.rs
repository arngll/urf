// SPDX-License-Identifier: ISC

use rusqlite::ToSql;
use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ValueRef};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Octets<T>(pub T);

impl<T: AsRef<[u8]>> ToSql for Octets<T> {
    fn to_sql(&self, parameter: Assign) -> rusqlite::Result<()> {
        ValueRef::Text(self.0.as_ref()).to_sql(parameter)
    }
}

impl<T: From<Vec<u8>>> FromSql for Octets<T> {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value {
            ValueRef::Text(octets) => Ok(Self(octets.to_vec().into())),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use rusqlite::{Connection, params};

    fn table() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE names (name TEXT NOT NULL)").unwrap();
        conn
    }

    fn kept(name: &[u8]) -> (String, Vec<u8>) {
        let conn = table();
        conn.execute("INSERT INTO names VALUES (?1)", params![Octets(name)]).unwrap();
        conn.query_row(
            "SELECT typeof(name), name FROM names WHERE name = ?1",
            [Octets(name)],
            |row| Ok((row.get(0)?, row.get::<_, Octets<Vec<u8>>>(1)?.0)),
        )
        .unwrap()
    }

    #[test]
    fn octets_are_kept_as_text_whether_or_not_they_are_utf_8() {
        assert_eq!(kept(b"N7LEM"), ("text".to_owned(), b"N7LEM".to_vec()));
        assert_eq!(kept(b"M\xDCLLER"), ("text".to_owned(), b"M\xDCLLER".to_vec()));
        assert_eq!(kept(b"a\0\xFF"), ("text".to_owned(), b"a\0\xFF".to_vec()));
        assert_eq!(kept(b""), ("text".to_owned(), Vec::new()));
    }

    #[test]
    fn octets_equal_the_same_text_written_in_a_statement() {
        let conn = table();
        conn.execute("INSERT INTO names VALUES ('N7LEM')", []).unwrap();
        let mut stmt = conn.prepare("SELECT 1 FROM names WHERE name = ?1").unwrap();
        assert!(stmt.exists([Octets("N7LEM")]).unwrap());
        assert!(!stmt.exists([Octets("n7lem")]).unwrap());
    }

    #[test]
    fn a_blob_in_a_column_of_text_is_an_error() {
        let conn = table();
        conn.execute("INSERT INTO names VALUES (x'4E374C454D')", []).unwrap();
        let read = conn.query_row("SELECT name FROM names", [], |row| {
            row.get::<_, Octets<Vec<u8>>>(0).map(|name| name.0)
        });
        assert_eq!(
            read.unwrap_err().to_string(),
            "Invalid column type Blob at index: 0, name: name"
        );
    }
}
