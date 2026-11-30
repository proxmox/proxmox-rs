#![cfg(feature = "api")]

mod acl_update;

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Error, bail};
use proxmox_access_control::init::AclUpdate;
use proxmox_product_config::open_api_lockfile;
use serde_json::{Value, json};

static LOCK: OnceLock<PathBuf> = OnceLock::new();
static CALLS: AtomicUsize = AtomicUsize::new(0);
static FAIL_SAVE: AtomicBool = AtomicBool::new(false);

fn guard(update: &AclUpdate<'_>) -> Result<Option<Box<dyn std::any::Any + Send>>, Error> {
    CALLS.fetch_add(1, Ordering::Relaxed);
    let acl_lock = LOCK.get().unwrap().with_file_name(".acl.lck");
    drop(open_api_lockfile(acl_lock, Some(Duration::ZERO), true)?);
    assert_eq!(update.caller.to_string(), "user@test");
    if update.path != "/object" && !update.delete {
        bail!("product veto");
    }
    let lock = open_api_lockfile(LOCK.get().unwrap(), Some(Duration::ZERO), true)?;
    Ok(Some(Box::new(lock)))
}

fn try_lock() -> std::io::Result<()> {
    let mut file = File::open(LOCK.get().unwrap())?;
    proxmox_sys::fs::lock_file(&mut file, true, Some(Duration::ZERO))
}

fn at_save() -> Result<(), Error> {
    assert_eq!(try_lock().unwrap_err().kind(), ErrorKind::WouldBlock);
    if FAIL_SAVE.load(Ordering::Relaxed) {
        bail!("cannot increment generation");
    }
    Ok(())
}

#[test]
fn guarded_put() -> Result<(), Error> {
    let dir = tempfile::tempdir()?;
    LOCK.set(dir.path().join("object.lock")).unwrap();
    let config = acl_update::Config::setup(dir.path(), at_save)?;
    proxmox_access_control::init::init_with_acl_write_guard(config, dir.path(), guard)?;
    let acl = dir.path().join("acl.cfg");
    // All cases share one registration because access control is initialized once per process.
    unauthorized_update(&acl);
    product_veto(&acl)?;
    digest_mismatch(&acl)?;
    successful_write(&acl)?;
    failed_generation_update(&acl)
}

fn update(path: &str, id: &str) -> Value {
    json!({"path": path, "auth-id": id, "role": "Audit"})
}

fn unauthorized_update(acl: &Path) {
    let err = acl_update::put(update("/object", "other@test!key")).unwrap_err();
    assert!(
        err.to_string()
            .contains("only set ACL items for their own API tokens")
    );
    assert_eq!(CALLS.load(Ordering::Relaxed), 0);
    assert!(!acl.exists());
}

fn product_veto(acl: &Path) -> Result<(), Error> {
    let err = acl_update::put(update("/invalid", "user@test!missing")).unwrap_err();
    assert_eq!(err.to_string(), "product veto");
    let err = acl_update::put(update("/object", "user@test!missing")).unwrap_err();
    assert_eq!(err.to_string(), "no such API token");
    assert!(!acl.exists());
    Ok(try_lock()?)
}

fn digest_mismatch(acl: &Path) -> Result<(), Error> {
    let mut params = update("/object", "user@test!key");
    params["digest"] = "00".repeat(32).into();
    let err = acl_update::put(params).unwrap_err();
    assert!(err.to_string().contains("detected modified configuration"));
    assert!(!acl.exists());
    Ok(try_lock()?)
}

fn successful_write(acl: &Path) -> Result<(), Error> {
    acl_update::put(update("/object", "user@test!key"))?;
    assert_eq!(
        fs::read_to_string(acl)?,
        "acl:1:/object:user@test!key:Audit\n"
    );
    Ok(try_lock()?)
}

fn failed_generation_update(acl: &Path) -> Result<(), Error> {
    fs::write(
        acl,
        "acl:1:/obsolete:user@test!key:Audit\nacl:1:/obsolete/child:user@test!key:Audit\n",
    )?;
    FAIL_SAVE.store(true, Ordering::Relaxed);
    let mut params = update("/obsolete", "user@test!key");
    params["delete"] = true.into();
    let err = acl_update::put(params).unwrap_err();
    assert_eq!(err.to_string(), "cannot increment generation");
    assert_eq!(
        fs::read_to_string(acl)?,
        "acl:1:/obsolete/child:user@test!key:Audit\n"
    );
    try_lock()?;
    Ok(())
}
