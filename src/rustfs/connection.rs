use std::{borrow::Cow, net::SocketAddr};

#[cfg(feature = "blocking")]
use testcontainers::Container;
use testcontainers::{core::EndpointError, ContainerAsync, Image};

use super::{
    RustFS, RustFSCredentials, API_PORT, CONSOLE_PORT, DEFAULT_ACCESS_KEY, DEFAULT_REGION,
    DEFAULT_SECRET_KEY,
};

/// Connection settings for a running RustFS container.
///
/// The S3 URL comes from [`RawContainer::get_endpoint`](testcontainers::core::RawContainer::get_endpoint),
/// which prefers IPv4 and falls back to IPv6. The console URL is present only when
/// the console is enabled and port `9001` is published, so a container that
/// publishes only the S3 port still yields an API endpoint.
///
/// Credentials and region come from the image environment, then from any
/// `RUSTFS_ACCESS_KEY`, `RUSTFS_SECRET_KEY`, `RUSTFS_REGION`, and
/// `RUSTFS_CONSOLE_ENABLE` pairs passed to
/// [`from_async_container_with_env`](Self::from_async_container_with_env).
/// [`ImageExt::with_env_var`](testcontainers::ImageExt::with_env_var) stores
/// overrides on [`ContainerRequest`](testcontainers::ContainerRequest). A started
/// container does not expose that request, so pass the same pairs here when a
/// test sets them with `with_env_var`. `RUSTFS_CONSOLE_ENABLE=false` (any ASCII
/// case) drops the console URL.
///
/// # Example
/// ```
/// use testcontainers_modules::{
///     rustfs::{RustFS, RustFSConnectionInfo},
///     testcontainers::runners::AsyncRunner,
/// };
///
/// # #[tokio::main]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let container = RustFS::default()
///     .with_credentials("test-access-key", "test-secret-key")
///     .start()
///     .await?;
/// let connection = RustFSConnectionInfo::from_async_container(&container).await?;
/// let _endpoint = connection.s3_endpoint();
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustFSConnectionInfo {
    s3_endpoint: String,
    console_endpoint: Option<String>,
    credentials: RustFSCredentials,
    region: String,
}

impl RustFSConnectionInfo {
    /// Reads connection settings from an asynchronously started RustFS container.
    ///
    /// Environment variables set with `ImageExt::with_env_var` are not visible
    /// on the running container. Use [`Self::from_async_container_with_env`] to
    /// apply those overrides.
    pub async fn from_async_container(
        container: &ContainerAsync<RustFS>,
    ) -> Result<Self, EndpointError> {
        Self::from_async_container_with_env(container, std::iter::empty::<(&str, &str)>()).await
    }

    /// Reads connection settings and applies `RUSTFS_*` environment overrides.
    ///
    /// Overrides are applied after the image environment, so they replace typed
    /// builder values for the same key. This matches `ContainerRequest`, which
    /// appends `with_env_var` entries after the image environment.
    pub async fn from_async_container_with_env(
        container: &ContainerAsync<RustFS>,
        overrides: impl IntoIterator<Item = (impl AsRef<str>, impl AsRef<str>)>,
    ) -> Result<Self, EndpointError> {
        let (credentials, region, console_enabled) = settings_for(container.image(), overrides);
        let console_endpoint = if console_enabled {
            published_http_endpoint(container.get_endpoint(CONSOLE_PORT).await)?
        } else {
            None
        };
        Ok(Self::from_parts(
            container.get_endpoint(API_PORT).await?,
            console_endpoint,
            credentials,
            region,
        ))
    }

    /// Reads connection settings from a synchronously started RustFS container.
    ///
    /// See [`Self::from_async_container`] for environment-override behavior.
    #[cfg(feature = "blocking")]
    pub fn from_container(container: &Container<RustFS>) -> Result<Self, EndpointError> {
        Self::from_container_with_env(container, std::iter::empty::<(&str, &str)>())
    }

    /// Reads synchronous connection settings and applies `RUSTFS_*` overrides.
    ///
    /// See [`Self::from_async_container_with_env`].
    #[cfg(feature = "blocking")]
    pub fn from_container_with_env(
        container: &Container<RustFS>,
        overrides: impl IntoIterator<Item = (impl AsRef<str>, impl AsRef<str>)>,
    ) -> Result<Self, EndpointError> {
        let (credentials, region, console_enabled) = settings_for(container.image(), overrides);
        let console_endpoint = if console_enabled {
            published_http_endpoint(container.get_endpoint(CONSOLE_PORT))?
        } else {
            None
        };
        Ok(Self::from_parts(
            container.get_endpoint(API_PORT)?,
            console_endpoint,
            credentials,
            region,
        ))
    }

    /// Returns the HTTP URL for the S3-compatible API.
    pub fn s3_endpoint(&self) -> &str {
        &self.s3_endpoint
    }

    /// Returns the HTTP URL for the web console, when it is enabled and published.
    pub fn console_endpoint(&self) -> Option<&str> {
        self.console_endpoint.as_deref()
    }

    /// Returns the S3 credentials, including any applied environment overrides.
    pub fn credentials(&self) -> &RustFSCredentials {
        &self.credentials
    }

    /// Returns the S3 region, including any applied environment override.
    pub fn region(&self) -> &str {
        &self.region
    }

    fn from_parts(
        s3: SocketAddr,
        console_endpoint: Option<String>,
        credentials: RustFSCredentials,
        region: String,
    ) -> Self {
        Self {
            s3_endpoint: http_url(s3),
            console_endpoint,
            credentials,
            region,
        }
    }
}

fn http_url(address: SocketAddr) -> String {
    format!("http://{address}")
}

/// Turns a published port into an HTTP URL.
///
/// A port that Docker did not publish becomes `None` instead of an error, so
/// connection info can still describe the S3 API when the console port is absent.
fn published_http_endpoint(
    lookup: Result<SocketAddr, EndpointError>,
) -> Result<Option<String>, EndpointError> {
    match lookup {
        Ok(address) => Ok(Some(http_url(address))),
        Err(EndpointError::PortNotPublished { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

fn settings_for(
    image: &RustFS,
    overrides: impl IntoIterator<Item = (impl AsRef<str>, impl AsRef<str>)>,
) -> (RustFSCredentials, String, bool) {
    let mut access_key = DEFAULT_ACCESS_KEY.to_owned();
    let mut secret_key = DEFAULT_SECRET_KEY.to_owned();
    let mut region = DEFAULT_REGION.to_owned();
    let mut console_enabled = true;
    for (key, value) in image.env_vars() {
        let key: Cow<'_, str> = key.into();
        let value: Cow<'_, str> = value.into();
        apply_setting(
            &mut access_key,
            &mut secret_key,
            &mut region,
            &mut console_enabled,
            key.as_ref(),
            value.as_ref(),
        );
    }
    for (key, value) in overrides {
        apply_setting(
            &mut access_key,
            &mut secret_key,
            &mut region,
            &mut console_enabled,
            key.as_ref(),
            value.as_ref(),
        );
    }
    (
        RustFSCredentials::new(access_key, secret_key),
        region,
        console_enabled,
    )
}

fn apply_setting(
    access_key: &mut String,
    secret_key: &mut String,
    region: &mut String,
    console_enabled: &mut bool,
    key: &str,
    value: &str,
) {
    match key {
        "RUSTFS_ACCESS_KEY" => *access_key = value.to_owned(),
        "RUSTFS_SECRET_KEY" => *secret_key = value.to_owned(),
        "RUSTFS_REGION" => *region = value.to_owned(),
        "RUSTFS_CONSOLE_ENABLE" => *console_enabled = !value.eq_ignore_ascii_case("false"),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_url_brackets_ipv6() {
        let ipv4: SocketAddr = "127.0.0.1:9000".parse().unwrap();
        let ipv6: SocketAddr = "[::1]:9000".parse().unwrap();
        assert_eq!(http_url(ipv4), "http://127.0.0.1:9000");
        assert_eq!(http_url(ipv6), "http://[::1]:9000");
    }

    #[test]
    fn unpublished_console_port_is_optional() {
        let missing =
            published_http_endpoint(Err(EndpointError::PortNotPublished { port: CONSOLE_PORT }))
                .unwrap();
        assert_eq!(missing, None);

        let present = published_http_endpoint(Ok("192.0.2.10:19001".parse().unwrap())).unwrap();
        assert_eq!(present.as_deref(), Some("http://192.0.2.10:19001"));
    }

    #[test]
    fn env_overrides_replace_typed_settings() {
        let image = RustFS::default()
            .with_credentials("typed-access", "typed-secret")
            .with_region("eu-west-1")
            .with_console_enabled(true);
        let (credentials, region, console_enabled) = settings_for(
            &image,
            [
                ("RUSTFS_ACCESS_KEY", "override-access"),
                ("RUSTFS_REGION", "ap-south-1"),
                ("RUSTFS_CONSOLE_ENABLE", "false"),
                ("UNRELATED", "ignored"),
            ],
        );
        assert_eq!(credentials.access_key(), "override-access");
        assert_eq!(credentials.secret_key(), "typed-secret");
        assert_eq!(region, "ap-south-1");
        assert!(!console_enabled);
        assert!(!format!("{credentials:?}").contains("typed-secret"));
    }

    #[test]
    fn disabled_console_skips_port_lookup() {
        let image = RustFS::default().with_console_enabled(false);
        let (credentials, region, console_enabled) =
            settings_for(&image, std::iter::empty::<(&str, &str)>());
        assert_eq!(credentials.access_key(), DEFAULT_ACCESS_KEY);
        assert_eq!(region, DEFAULT_REGION);
        assert!(!console_enabled);
        let info = RustFSConnectionInfo::from_parts(
            "127.0.0.1:9000".parse().unwrap(),
            None,
            credentials,
            region,
        );
        assert_eq!(info.s3_endpoint(), "http://127.0.0.1:9000");
        assert_eq!(info.console_endpoint(), None);
    }

    #[tokio::test]
    async fn rustfs_connection_info_endpoints() -> Result<(), Box<dyn std::error::Error + 'static>>
    {
        use testcontainers::runners::AsyncRunner;

        let image = RustFS::default()
            .with_credentials("conn-access", "conn-secret")
            .with_region("eu-central-1");
        let node = image.start().await?;
        let connection = RustFSConnectionInfo::from_async_container(&node).await?;
        let s3 = node.get_endpoint(API_PORT).await?;
        let console = node.get_endpoint(CONSOLE_PORT).await?;
        let console_url = http_url(console);
        assert_eq!(connection.s3_endpoint(), http_url(s3));
        assert_eq!(connection.console_endpoint(), Some(console_url.as_str()));
        assert_eq!(connection.credentials().access_key(), "conn-access");
        assert_eq!(connection.credentials().secret_key(), "conn-secret");
        assert_eq!(connection.region(), "eu-central-1");

        let overridden = RustFSConnectionInfo::from_async_container_with_env(
            &node,
            [("RUSTFS_REGION", "ap-south-1")],
        )
        .await?;
        assert_eq!(overridden.region(), "ap-south-1");
        assert_eq!(overridden.credentials().access_key(), "conn-access");
        Ok(())
    }

    #[cfg(feature = "blocking")]
    #[test]
    fn rustfs_connection_info_from_sync_container(
    ) -> Result<(), Box<dyn std::error::Error + 'static>> {
        use testcontainers::runners::SyncRunner;

        let image = RustFS::default().with_console_enabled(false);
        let node = SyncRunner::start(image)?;
        let connection = RustFSConnectionInfo::from_container(&node)?;
        let s3 = node.get_endpoint(API_PORT)?;
        assert_eq!(connection.s3_endpoint(), http_url(s3));
        assert_eq!(connection.console_endpoint(), None);
        Ok(())
    }
}
