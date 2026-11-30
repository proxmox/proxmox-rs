use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{Error, bail};
use nix::unistd::{Uid, User};
use proxmox_access_control::api::ACL_ROUTER;
use proxmox_access_control::init::AccessControlConfig;
use proxmox_router::{ApiHandler, RpcEnvironment, cli::CliEnvironment};
use serde_json::Value;

pub struct Config {
    roles: HashMap<&'static str, (u64, &'static str)>,
    privileges: HashMap<&'static str, u64>,
    on_save: fn() -> Result<(), Error>,
}

impl AccessControlConfig for Config {
    fn privileges(&self) -> &HashMap<&str, u64> {
        &self.privileges
    }

    fn roles(&self) -> &HashMap<&str, (u64, &str)> {
        &self.roles
    }

    fn acl_modify_privileges(&self) -> u64 {
        1
    }

    fn increment_cache_generation(&self) -> Result<(), Error> {
        (self.on_save)()
    }

    fn check_acl_path(&self, path: &str) -> Result<(), Error> {
        if path != "/object" {
            bail!("invalid path");
        }
        Ok(())
    }
}

impl Config {
    pub fn setup(dir: &Path, on_save: fn() -> Result<(), Error>) -> Result<&'static Self, Error> {
        let user = User::from_uid(Uid::current())?.unwrap();
        proxmox_product_config::init(user.clone(), user);
        fs::write(dir.join("user.cfg"), "token: user@test!key\n")?;
        Ok(Box::leak(Box::new(Self {
            roles: HashMap::from([("Audit", (2, ""))]),
            privileges: HashMap::from([("Modify", 1), ("Audit", 2)]),
            on_save,
        })))
    }
}

pub fn put(params: Value) -> Result<(), Error> {
    let mut env = CliEnvironment::new();
    env.set_auth_id(Some("user@test".into()));
    let method = ACL_ROUTER.put.unwrap();
    assert!(method.protected);
    let ApiHandler::Sync(handler) = method.handler else {
        panic!("expected a synchronous ACL update");
    };
    handler(params, method, &mut env)?;
    Ok(())
}
