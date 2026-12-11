use anyhow::{Context, ensure};
use std::{net::SocketAddr, path::PathBuf};

#[derive(Clone, Debug)]
pub struct Config {
    pub fluent_socket: PathBuf,
    pub mdm_socket: PathBuf,
    pub admin_addr: SocketAddr,
    pub endpoint: String,
    pub strict: bool,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::parse(|name| match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(error) => Err(error.into()),
        })
    }

    pub fn parse(
        mut lookup: impl FnMut(&str) -> anyhow::Result<Option<String>>,
    ) -> anyhow::Result<Self> {
        let mut value = |key, default: &str| -> anyhow::Result<String> {
            Ok(lookup(key)?.unwrap_or_else(|| default.to_owned()))
        };
        let fluent_socket = PathBuf::from(value(
            "GENEVA_FLUENT_SOCKET",
            "/var/run/mdsd/default_fluent.socket",
        )?);
        let mdm_socket = PathBuf::from(value("GENEVA_MDM_SOCKET", "/var/etw/mdm_ifx.socket")?);
        ensure!(
            fluent_socket != mdm_socket,
            "Geneva sockets must have different paths"
        );
        let admin_addr = value("GENEVA_ADMIN_ADDR", "0.0.0.0:18080")?
            .parse()
            .context("invalid GENEVA_ADMIN_ADDR")?;
        let endpoint = value("OTEL_EXPORTER_OTLP_ENDPOINT", "http://lgtm:4318")?;
        let url = reqwest::Url::parse(&endpoint).context("invalid OTLP endpoint")?;
        ensure!(
            url.scheme() == "http"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "OTLP endpoint must be HTTP without credentials, query or fragment"
        );
        let strict = match value("GENEVA_STRICT_VALIDATION", "false")?.as_str() {
            "true" => true,
            "false" => false,
            _ => anyhow::bail!("GENEVA_STRICT_VALIDATION must be true or false"),
        };
        Ok(Self {
            fluent_socket,
            mdm_socket,
            admin_addr,
            endpoint: url.as_str().trim_end_matches('/').to_owned(),
            strict,
        })
    }

    pub fn admin_endpoint(&self) -> String {
        let mut address = self.admin_addr;
        if address.ip().is_unspecified() {
            address.set_ip(if address.is_ipv4() {
                std::net::Ipv4Addr::LOCALHOST.into()
            } else {
                std::net::Ipv6Addr::LOCALHOST.into()
            });
        }
        format!("http://{address}")
    }
}
