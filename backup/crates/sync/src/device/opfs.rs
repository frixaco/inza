//! Web: the device database in OPFS (§9.8), through the `opfs-sahpool` VFS
//! of `sqlite-wasm-vfs`. Must run in a dedicated worker in a secure context.
//!
//! Only one tab per origin opens the database; it holds a Web Locks API lock
//! and other tabs send their operations to it over a `BroadcastChannel`
//! (§9.4). That coordination lives in the web app.

use rusqlite::{Connection, OpenFlags};
use sqlite_wasm_vfs::sahpool::{OpfsSAHPoolCfgBuilder, install};

use crate::error::{Error, Result};

/// Name of the VFS that [`install_opfs`] registers.
pub const VFS_NAME: &str = "inza-opfs";

/// Installs the OPFS pool VFS. Call it once per worker before
/// [`open_opfs`].
pub async fn install_opfs(directory: &str) -> Result<()> {
    let cfg = OpfsSAHPoolCfgBuilder::new()
        .vfs_name(VFS_NAME)
        .directory(directory)
        .build();
    install::<sqlite_wasm_rs::WasmOsCallback>(&cfg, false)
        .await
        .map(|_| ())
        .map_err(|e| Error::Storage(format!("OPFS: {e}")))
}

/// Opens (or creates) a database file in OPFS.
pub fn open_opfs(name: &str) -> Result<Connection> {
    let conn = Connection::open_with_flags_and_vfs(
        name,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        VFS_NAME,
    )?;
    // The pool VFS has no shared memory, so WAL needs an exclusive lock,
    // set before the first read: SQLite then keeps the WAL index in heap
    // memory. Only one connection opens the database (§9.4). A WAL commit
    // writes each changed page once; a rollback journal wrote it twice.
    conn.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    Ok(conn)
}
