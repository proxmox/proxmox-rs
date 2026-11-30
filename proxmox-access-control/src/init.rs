use std::collections::HashMap;
use std::sync::OnceLock;

use anyhow::{Error, format_err};

use proxmox_auth_api::types::{Authid, Userid};
use proxmox_section_config::SectionConfigData;

use crate::types::TokenPolicy;

static ACCESS_CONF: OnceLock<&'static dyn AccessControlConfig> = OnceLock::new();

/// This trait specifies the functions a product needs to implement to get ACL tree based access
/// control management from this plugin.
pub trait AccessControlConfig: Send + Sync {
    /// Returns a mapping of all recognized privileges and their corresponding `u64` value.
    fn privileges(&self) -> &HashMap<&str, u64>;

    /// Returns a mapping of all recognized roles and their corresponding `u64` value as well as
    /// a comment.
    fn roles(&self) -> &HashMap<&str, (u64, &str)>;

    /// Checks whether an `Authid` has super user privileges or not.
    ///
    /// Default: Always returns `false`.
    fn is_superuser(&self, _auth_id: &Authid) -> bool {
        false
    }

    /// Checks whether a user is part of a group.
    ///
    /// Default: Always returns `false`.
    fn is_group_member(&self, _user_id: &Userid, _group: &str) -> bool {
        false
    }

    /// Returns the current cache generation of the user and acl configs. If the generation was
    /// incremented since the last time the cache was queried, the configs are loaded again from
    /// disk.
    ///
    /// Returning `None` will always reload the cache.
    ///
    /// Default: Always returns `None`.
    fn cache_generation(&self) -> Option<usize> {
        None
    }

    /// Increment the cache generation of user and acl configs. This indicates that they were
    /// changed on disk.
    ///
    /// Default: Does nothing.
    fn increment_cache_generation(&self) -> Result<(), Error> {
        Ok(())
    }

    /// Optionally returns a role that has no access to any resource.
    ///
    /// Default: Returns `None`.
    fn role_no_access(&self) -> Option<&str> {
        None
    }

    /// Optionally returns a role that is allowed to access all resources.
    ///
    /// Default: Returns `None`.
    fn role_admin(&self) -> Option<&str> {
        None
    }

    /// Called after the user configuration is loaded to potentially re-add fixed users, such as a
    /// `root@pam` user.
    fn init_user_config(&self, config: &mut SectionConfigData) -> Result<(), Error> {
        let _ = config;
        Ok(())
    }

    /// This is used to determined what access control list entries a user is allowed to read.
    ///
    /// Override this if you want to use the `api` feature.
    fn acl_audit_privileges(&self) -> u64 {
        0
    }

    /// This is used to determine what privileges are needed to modify the access control list.
    ///
    /// Override this if you want to use the `api` feature.
    fn acl_modify_privileges(&self) -> u64 {
        0
    }

    /// Used to determine which paths are valid in a given `AclTree`.
    ///
    /// Override this if you want to use the `api` feature.
    fn check_acl_path(&self, path: &str) -> Result<(), Error> {
        let _ = path;
        Ok(())
    }

    /// Whether the API endpoints to inspect the ACL should use partial permission matching or not.
    ///
    /// Override this if the product in question uses more than one bit to specify permissions (so,
    /// in case it is *not* using a bitmap) and the match between permissions needs to be exact.
    fn allow_partial_permission_match(&self) -> bool {
        true
    }

    /// Returns the token policy to enforce when API tokens are created or updated, if any.
    ///
    /// Override this to return the policy from the product's configuration. Return an error if that
    /// configuration cannot be loaded, so token creation and expiration date updates fail instead
    /// of silently proceeding without the policy. The token API calls this while holding the user
    /// configuration lock, so implementations must not acquire that lock.
    ///
    /// Default: Returns `Ok(None)`, no policy is enforced.
    fn token_policy(&self) -> Result<Option<TokenPolicy>, Error> {
        Ok(None)
    }
}

pub fn init_access_config(config: &'static dyn AccessControlConfig) -> Result<(), Error> {
    ACCESS_CONF
        .set(config)
        .map_err(|_e| format_err!("cannot initialize acl tree config twice!"))
}

pub(crate) fn access_conf() -> &'static dyn AccessControlConfig {
    *ACCESS_CONF
        .get()
        .expect("please initialize the acm config before using it!")
}

#[cfg(feature = "impl")]
pub use impl_feature::init;
#[cfg(feature = "api")]
pub use impl_feature::{AclUpdate, AclWriteGuardFn, init_with_acl_write_guard};

#[cfg(feature = "impl")]
pub(crate) mod impl_feature {
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use anyhow::{Error, format_err};

    use crate::init::{AccessControlConfig, init_access_config};

    #[cfg(feature = "api")]
    use proxmox_auth_api::types::Authid;

    /// An ACL update as seen by a product guard, see [`AclWriteGuardFn`].
    #[cfg(feature = "api")]
    #[non_exhaustive]
    pub struct AclUpdate<'a> {
        /// The authenticated caller, already allowed to make this kind of update.
        pub caller: &'a Authid,
        /// The requested ACL path. It is not validated yet, and on delete it may name an object
        /// that no longer exists.
        pub path: &'a str,
        /// Whether the update removes an entry.
        pub delete: bool,
    }

    /// Check a product constraint on an ACL update, for example for a path that refers to an
    /// object in another configuration file.
    ///
    /// The ACL update calls the guard after the caller's permission check, before recipient and
    /// path validation, locking the ACL file and the digest check. A returned value, typically a
    /// lock guard of the product's configuration, is held until the update returns, including on
    /// error. The guard must not lock the ACL file itself, and product code must never take the
    /// lock it returns while holding the ACL lock. An error that is not an `HttpError` is reported
    /// as HTTP 400.
    #[cfg(feature = "api")]
    pub type AclWriteGuardFn =
        fn(update: &AclUpdate<'_>) -> Result<Option<Box<dyn std::any::Any + Send>>, Error>;

    struct ServerConfig {
        dir: PathBuf,
        #[cfg(feature = "api")]
        guard: Option<AclWriteGuardFn>,
    }

    static SERVER_CONFIG: OnceLock<ServerConfig> = OnceLock::new();

    pub fn init<P: AsRef<Path>>(
        acm_config: &'static dyn AccessControlConfig,
        config_dir: P,
    ) -> Result<(), Error> {
        init_server(
            acm_config,
            ServerConfig {
                dir: config_dir.as_ref().to_owned(),
                #[cfg(feature = "api")]
                guard: None,
            },
        )
    }

    /// Initialize server access control with an additional constraint on updates via the ACL API.
    /// Use this instead of [`init`] in every process that dispatches the ACL PUT handler.
    #[cfg(feature = "api")]
    pub fn init_with_acl_write_guard<P: AsRef<Path>>(
        acm_config: &'static dyn AccessControlConfig,
        config_dir: P,
        guard: AclWriteGuardFn,
    ) -> Result<(), Error> {
        init_server(
            acm_config,
            ServerConfig {
                dir: config_dir.as_ref().to_owned(),
                guard: Some(guard),
            },
        )
    }

    fn init_server(
        acm_config: &'static dyn AccessControlConfig,
        config: ServerConfig,
    ) -> Result<(), Error> {
        init_access_config(acm_config)?;
        SERVER_CONFIG
            .set(config)
            .map_err(|_e| format_err!("cannot initialize acl tree config twice!"))
    }

    #[cfg(feature = "api")]
    pub(crate) fn acl_write_guard() -> Option<AclWriteGuardFn> {
        server_config().guard
    }

    fn conf_dir() -> &'static Path {
        &server_config().dir
    }

    fn server_config() -> &'static ServerConfig {
        SERVER_CONFIG
            .get()
            .expect("please initialize acm config dir before using it!")
    }

    pub(crate) fn acl_config() -> PathBuf {
        conf_dir().join("acl.cfg")
    }

    pub(crate) fn acl_config_lock() -> PathBuf {
        conf_dir().join(".acl.lck")
    }

    pub(crate) fn user_config() -> PathBuf {
        conf_dir().join("user.cfg")
    }

    pub(crate) fn user_config_lock() -> PathBuf {
        conf_dir().join(".user.lck")
    }

    pub(crate) fn token_shadow() -> PathBuf {
        conf_dir().join("token.shadow")
    }

    pub(crate) fn token_shadow_lock() -> PathBuf {
        conf_dir().join("token.shadow.lock")
    }
}
