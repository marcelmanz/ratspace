//! Clipboard history storage and limits.
use crate::config::ClipboardConfig;
use anyhow::{Context, bail};
use rusqlite::{Connection, OptionalExtension, Result, TransactionBehavior, params};
use std::{
    fs::{DirBuilder, OpenOptions, Permissions},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_PREVIEW_BYTES: usize = 1024;
const LOCK_TIMEOUT: Duration = Duration::from_secs(1);
const SCHEMA_VERSION: i64 = 1;

const CONFIGURE: &str = "
    PRAGMA journal_mode = DELETE;
    PRAGMA synchronous = NORMAL;
    PRAGMA secure_delete = ON;";

const CREATE_TABLES: &str = "
    CREATE TABLE entries (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        text TEXT NOT NULL,
        lines INTEGER NOT NULL,
        position INTEGER NOT NULL
    );
    CREATE TABLE settings (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        max_entries INTEGER NOT NULL
    );";

const SAVE_MAX_ENTRIES: &str = "
    INSERT OR REPLACE INTO settings (id, max_entries) VALUES (1, ?1)";

const MOVE_TO_TOP: &str = "
    UPDATE entries SET position = (SELECT max(position) + 1 FROM entries)
    WHERE text = ?1";

const INSERT_AT_TOP: &str = "
    INSERT INTO entries (text, lines, position)
    SELECT ?1, ?2, coalesce(max(position), 0) + 1 FROM entries";

const FIND_OVER_LIMIT: &str = "
    SELECT max(position) FROM (
        SELECT
            position,
            row_number() OVER newest AS entry_count,
            sum(octet_length(text)) OVER newest AS total_bytes
        FROM entries
        WINDOW newest AS (ORDER BY position DESC)
    )
    WHERE entry_count > ?1 OR total_bytes > ?2";

const LIST_ENTRIES: &str = "
    SELECT id, substr(CAST(text AS BLOB), 1, ?1), lines FROM entries
    ORDER BY position DESC";

pub(crate) struct Preview {
    pub(crate) id: i64,
    pub(crate) text: String,
    pub(crate) lines: i64,
}

pub(crate) type SharedHistory = Arc<Mutex<History>>;

pub(crate) struct History {
    database: Connection,
    /// Why the history is kept only in memory.
    pub(crate) open_error: Option<String>,
}

impl History {
    fn database_path(persist: bool) -> Option<PathBuf> {
        let directory = if persist {
            dirs::state_dir()
        } else {
            dirs::runtime_dir()
        };
        Some(directory?.join("ratspace/clipboard.db"))
    }

    pub(crate) fn open_shared(config: &ClipboardConfig) -> anyhow::Result<SharedHistory> {
        let path = Self::database_path(config.persist);
        let history = Self::open(path.as_deref(), config.history_entries)?;
        Ok(Arc::new(Mutex::new(history)))
    }

    pub(crate) fn open(path: Option<&Path>, max_entries: usize) -> anyhow::Result<Self> {
        let opened = path
            .context("no runtime or state directory")
            .and_then(|path| Self::open_file(path, max_entries));

        opened.or_else(|error| {
            eprintln!("ratspace: clipboard history will not be saved: {error:#}");
            let mut history = Self::in_memory(max_entries)?;
            history.open_error = Some(format!("{error:#}"));
            Ok(history)
        })
    }

    fn open_file(path: &Path, max_entries: usize) -> anyhow::Result<Self> {
        if let Some(directory) = path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory)
                .with_context(|| format!("create {}", directory.display()))?;
        }

        let context = || format!("open {}", path.display());
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
            .and_then(|file| file.set_permissions(Permissions::from_mode(0o600)))
            .with_context(context)?;

        let database = Connection::open(path).with_context(context)?;

        Self::setup(database, max_entries).with_context(context)
    }

    fn in_memory(max_entries: usize) -> anyhow::Result<Self> {
        Self::setup(Connection::open_in_memory()?, max_entries)
    }

    fn setup(mut database: Connection, max_entries: usize) -> anyhow::Result<Self> {
        database.busy_timeout(LOCK_TIMEOUT)?;
        database.execute_batch(CONFIGURE)?;

        match schema_version(&database)? {
            0 => create_schema(&mut database)?,
            SCHEMA_VERSION => {}
            version => bail!("unsupported clipboard history version {version}"),
        }

        let mut history = Self {
            database,
            open_error: None,
        };
        history.set_max_entries(max_entries)?;
        Ok(history)
    }

    pub(crate) fn set_max_entries(&mut self, max_entries: usize) -> Result<()> {
        let max_entries = max_entries as i64;
        if saved_max_entries(&self.database)? == Some(max_entries) {
            return Ok(());
        }

        let transaction = self
            .database
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(SAVE_MAX_ENTRIES, [max_entries])?;
        delete_oldest(&transaction, max_entries)?;
        transaction.commit()
    }

    pub(crate) fn record(&mut self, text: &str) -> Result<()> {
        if text.trim().is_empty() || text.len() > MAX_TOTAL_BYTES {
            return Ok(());
        }

        let transaction = self
            .database
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let max_entries = saved_max_entries(&transaction)?.unwrap_or(0);
        if max_entries == 0 {
            return Ok(());
        }
        let already_recorded = transaction.execute(MOVE_TO_TOP, [text])? > 0;

        if !already_recorded {
            transaction.execute(INSERT_AT_TOP, params![text, text.lines().count() as i64])?;
            delete_oldest(&transaction, max_entries)?;
        }

        transaction.commit()
    }

    pub(crate) fn list(&self) -> Result<Vec<Preview>> {
        self.database
            .prepare(LIST_ENTRIES)?
            .query_map([MAX_PREVIEW_BYTES as i64], |row| {
                let bytes: Vec<u8> = row.get(1)?;
                let text = bytes.utf8_chunks().next().map_or("", |chunk| chunk.valid());
                Ok(Preview {
                    id: row.get(0)?,
                    text: text.to_owned(),
                    lines: row.get(2)?,
                })
            })?
            .collect()
    }

    pub(crate) fn get(&self, id: i64) -> Result<Option<Arc<str>>> {
        self.database
            .query_row("SELECT text FROM entries WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()
    }

    pub(crate) fn delete(&mut self, id: i64) -> Result<bool> {
        let deleted = self
            .database
            .execute("DELETE FROM entries WHERE id = ?1", [id])?;
        Ok(deleted > 0)
    }
}

fn schema_version(database: &Connection) -> Result<i64> {
    database.pragma_query_value(None, "user_version", |row| row.get(0))
}

fn create_schema(database: &mut Connection) -> Result<()> {
    let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if schema_version(&transaction)? == 0 {
        transaction.execute_batch(CREATE_TABLES)?;
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }

    transaction.commit()
}

fn saved_max_entries(database: &Connection) -> Result<Option<i64>> {
    database
        .query_row("SELECT max_entries FROM settings", [], |row| row.get(0))
        .optional()
}

fn delete_oldest(database: &Connection, max_entries: i64) -> Result<()> {
    let limits = [max_entries, MAX_TOTAL_BYTES as i64];
    let position: Option<i64> = database.query_row(FIND_OVER_LIMIT, limits, |row| row.get(0))?;
    let Some(position) = position else {
        return Ok(());
    };

    database.execute("DELETE FROM entries WHERE position <= ?1", [position])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, thread};

    fn history_of(max_entries: usize, texts: &[&str]) -> History {
        let mut history = History::in_memory(max_entries).unwrap();
        for &text in texts {
            history.record(text).unwrap();
        }
        history
    }

    fn ids(history: &History) -> Vec<i64> {
        let previews = history.list().unwrap();
        previews.iter().map(|preview| preview.id).collect()
    }

    fn contains_text(directory: &Path, text: &str) -> bool {
        fs::read_dir(directory).unwrap().any(|file| {
            let bytes = fs::read(file.unwrap().path()).unwrap();
            memchr::memmem::find(&bytes, text.as_bytes()).is_some()
        })
    }

    #[test]
    fn list_newest_first_without_blank_text() {
        let history = history_of(100, &["one", "", " \n\t", "two\nlines"]);
        let previews = history.list().unwrap();
        let previews: Vec<_> = previews
            .iter()
            .map(|preview| (preview.id, preview.text.as_str(), preview.lines))
            .collect();
        assert_eq!(previews, [(2, "two\nlines", 2), (1, "one", 1)]);
    }

    #[test]
    fn copying_again_moves_the_entry_up_and_keeps_its_id() {
        let history = history_of(100, &["one", "two", "three", "one"]);
        assert_eq!(ids(&history), [1, 3, 2]);
    }

    #[test]
    fn entry_limit_deletes_the_oldest() {
        let history = history_of(2, &["one", "two", "three"]);
        assert_eq!(ids(&history), [3, 2]);
        assert_eq!(history.get(1).unwrap(), None);
        assert_eq!(history.get(2).unwrap().as_deref(), Some("two"));
        assert!(ids(&history_of(0, &["one"])).is_empty());
    }

    #[test]
    fn byte_limit_deletes_the_oldest_but_skips_a_single_oversized_copy() {
        let half = MAX_TOTAL_BYTES / 2;
        let mut history = history_of(100, &["a".repeat(half).as_str(), &"b".repeat(half)]);
        assert_eq!(ids(&history), [2, 1]);
        history.record("c").unwrap();
        assert_eq!(ids(&history), [3, 2]);
        history.record(&"d".repeat(MAX_TOTAL_BYTES + 1)).unwrap();
        assert_eq!(ids(&history), [3, 2]);
    }

    #[test]
    fn preview_cuts_between_characters_but_get_returns_the_full_text() {
        let text = "€".repeat(MAX_PREVIEW_BYTES);
        let history = history_of(100, &[&text]);
        let previews = history.list().unwrap();
        let preview = previews.first().unwrap();
        assert_eq!(preview.text, "€".repeat(MAX_PREVIEW_BYTES / "€".len()));
        assert_eq!(
            history.get(preview.id).unwrap().as_deref(),
            Some(text.as_str())
        );
    }

    #[test]
    fn delete_removes_one_entry_without_reusing_its_id() {
        let mut history = history_of(100, &["one", "two"]);
        assert!(history.delete(2).unwrap());
        assert!(!history.delete(2).unwrap());
        assert_eq!(history.get(2).unwrap(), None);
        history.record("two").unwrap();
        assert_eq!(ids(&history), [3, 1]);
    }

    #[test]
    fn open_keeps_entries_in_a_file_only_the_user_can_read() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state/ratspace/clipboard.db");
        let mut history = History::open_file(&path, 100).unwrap();
        history.record("one").unwrap();
        history.record("two").unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        for file in fs::read_dir(path.parent().unwrap()).unwrap() {
            assert_eq!(mode(&file.unwrap().path()), 0o600);
        }
        drop(history);
        assert_eq!(ids(&History::open_file(&path, 100).unwrap()), [2, 1]);
    }

    #[test]
    fn instances_starting_together_all_open_the_file() {
        let root = tempfile::tempdir().unwrap();
        for round in 0..20 {
            let path = root.path().join(format!("{round}.db"));
            thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| History::open_file(&path, 100).unwrap());
                }
            });
        }
    }

    #[test]
    fn open_succeeds_while_another_instance_is_writing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("clipboard.db");
        let other = History::open_file(&path, 100).unwrap();
        other.database.execute_batch("BEGIN IMMEDIATE").unwrap();
        History::open_file(&path, 100).unwrap();
    }

    #[test]
    fn instances_record_to_the_same_list() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("clipboard.db");
        let mut first = History::open_file(&path, 100).unwrap();
        let mut second = History::open_file(&path, 100).unwrap();
        first.record("one").unwrap();
        second.record("two").unwrap();
        second.record("one").unwrap();
        assert_eq!(ids(&first), [1, 2]);
        assert_eq!(ids(&second), [1, 2]);

        thread::scope(|scope| {
            for (name, history) in [("first", &mut first), ("second", &mut second)] {
                scope.spawn(move || {
                    for number in 0..5 {
                        history.record(&format!("{name} {number}")).unwrap();
                        history.record(&format!("shared {number}")).unwrap();
                    }
                });
            }
        });
        let texts = |history: &History| -> Vec<_> {
            let previews = history.list().unwrap();
            previews.into_iter().map(|preview| preview.text).collect()
        };
        let mut recorded = texts(&first);
        assert_eq!(recorded, texts(&second));
        recorded.sort();
        recorded.dedup();
        assert_eq!(recorded.len(), 2 + 3 * 5);
        assert_eq!(ids(&first).len(), recorded.len());
    }

    #[test]
    fn unusable_files_are_left_alone_and_replaced_by_memory() {
        let root = tempfile::tempdir().unwrap();
        let damaged = root.path().join("damaged.db");
        fs::write(&damaged, "not a database".repeat(100)).unwrap();
        let newer = root.path().join("newer.db");
        let database = History::open_file(&newer, 100).unwrap().database;
        database
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(database);

        for path in [damaged, newer] {
            let before = fs::read(&path).unwrap();
            assert!(History::open_file(&path, 100).is_err());
            let mut history = History::open(Some(&path), 100).unwrap();
            assert!(history.open_error.is_some());
            history.record("one").unwrap();
            assert_eq!(ids(&history), [1]);
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        assert!(History::open(None, 100).is_ok());
    }

    #[test]
    fn changing_the_limit_applies_to_saved_and_later_copies() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("clipboard.db");
        let mut history = History::open_file(&path, 100).unwrap();
        for text in ["one", "two", "hunter2"] {
            history.record(text).unwrap();
        }
        assert_eq!(ids(&History::open_file(&path, 2).unwrap()), [3, 2]);

        history.set_max_entries(0).unwrap();
        assert!(ids(&history).is_empty());
        assert!(!contains_text(root.path(), "hunter2"));
        history.record("hunter2").unwrap();
        assert!(ids(&history).is_empty());
        assert!(!contains_text(root.path(), "hunter2"));

        history.set_max_entries(1).unwrap();
        history.record("three").unwrap();
        assert_eq!(history.list().unwrap()[0].text, "three");
    }

    #[test]
    fn the_latest_limit_applies_to_every_instance() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("clipboard.db");
        let mut first = History::open_file(&path, 100).unwrap();
        let mut second = History::open_file(&path, 100).unwrap();
        second.record("one").unwrap();
        first.set_max_entries(0).unwrap();
        second.record("two").unwrap();
        assert!(ids(&second).is_empty());

        let _third = History::open_file(&path, 1).unwrap();
        first.record("three").unwrap();
        second.record("four").unwrap();
        assert_eq!(first.list().unwrap().len(), 1);
        assert_eq!(first.list().unwrap()[0].text, "four");
    }

    #[test]
    fn a_limit_that_cannot_be_saved_is_an_error_and_changes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("clipboard.db");
        let mut history = History::open_file(&path, 100).unwrap();
        history.record("one").unwrap();
        let other = History::open_file(&path, 100).unwrap();
        other.database.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(history.set_max_entries(0).is_err());
        other.database.execute_batch("COMMIT").unwrap();
        history.record("two").unwrap();
        assert_eq!(ids(&history), [2, 1]);
    }

    #[test]
    fn a_changed_limit_is_kept_in_memory_when_the_file_stays_locked() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("clipboard.db");
        let other = History::open_file(&path, 100).unwrap();
        other.database.execute_batch("BEGIN IMMEDIATE").unwrap();
        let mut disabled = History::open(Some(&path), 0).unwrap();
        other.database.execute_batch("COMMIT").unwrap();
        disabled.record("hunter2").unwrap();
        assert!(ids(&disabled).is_empty());
        assert!(!contains_text(root.path(), "hunter2"));
    }

    #[test]
    fn deleted_and_evicted_text_does_not_remain_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let mut history = History::open_file(&root.path().join("clipboard.db"), 1).unwrap();
        let on_disk = |text| contains_text(root.path(), text);
        history.record("hunter2").unwrap();
        assert!(on_disk("hunter2"));
        history.record("swordfish").unwrap();
        assert!(!on_disk("hunter2"));
        assert!(on_disk("swordfish"));
        history.delete(2).unwrap();
        assert!(!on_disk("swordfish"));
    }

    #[test]
    fn text_deleted_while_another_instance_reads_does_not_remain_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("clipboard.db");
        let mut history = History::open_file(&path, 100).unwrap();
        history.record("hunter2").unwrap();
        let reader = History::open_file(&path, 100).unwrap();
        reader.database.execute_batch("BEGIN").unwrap();
        assert_eq!(ids(&reader), [1]);

        thread::scope(|scope| {
            let deleted = scope.spawn(|| history.delete(1).unwrap());
            thread::sleep(Duration::from_millis(50));
            assert_eq!(ids(&reader), [1]);
            reader.database.execute_batch("COMMIT").unwrap();
            assert!(deleted.join().unwrap());
        });
        assert!(!contains_text(root.path(), "hunter2"));
    }

    #[test]
    fn preview_continues_past_a_nul_byte() {
        let history = history_of(100, &["before\0after"]);
        assert_eq!(history.list().unwrap()[0].text, "before\0after");
    }
}
