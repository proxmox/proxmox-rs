#![cfg(feature = "api")]

mod acl_update;

use std::fs;

use anyhow::Error;
use serde_json::json;

#[test]
fn default_put() -> Result<(), Error> {
    let dir = tempfile::tempdir()?;
    let config = acl_update::Config::setup(dir.path(), || Ok(()))?;
    proxmox_access_control::init::init(config, dir.path())?;
    acl_update::put(json!({"path": "/object", "auth-id": "user@test!key", "role": "Audit"}))?;
    assert_eq!(
        fs::read_to_string(dir.path().join("acl.cfg"))?,
        "acl:1:/object:user@test!key:Audit\n"
    );
    Ok(())
}
