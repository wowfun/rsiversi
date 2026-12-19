use rsi_api_http::{HttpConfig, TlsFiles};
use rsi_application::{
    RsiError,
    arguments::{path_value, set_flag, set_option, string_value, utf8},
};
use serde::Deserialize;
use std::{ffi::OsString, net::SocketAddr, path::PathBuf};

fn invalid(message: impl std::fmt::Display) -> RsiError {
    RsiError::Boot(message.to_string())
}

pub(super) fn from_profile(desired: &rsi_meta::ConfigValue) -> Result<HttpConfig, RsiError> {
    let config = HttpConfig::deserialize(desired).map_err(invalid)?;
    let paths = config.tls.as_ref().map_or(0, |files| {
        files.certificate.as_os_str().len() + files.key.as_os_str().len()
    });
    rsi_counters::observe!(Budgets);
    if paths + config.public_origin.len() > 64 * 1024 {
        return Err(invalid("Serve HTTP configuration exceeds 64 KiB"));
    }
    config.validate().map_err(invalid)?;
    Ok(config)
}

pub(super) fn http_bytes(config: &HttpConfig) -> usize {
    config.public_origin.capacity()
        + config.tls.as_ref().map_or(0, |files| {
            files.certificate.capacity() + files.key.capacity()
        })
}

pub(crate) fn parse(arguments: &[OsString]) -> Result<HttpConfig, RsiError> {
    parse_inner(arguments, false).map(|(config, _)| config)
}
pub(crate) fn parse_product(
    arguments: &[OsString],
) -> Result<(HttpConfig, Option<rsi_web_control::Assets>), RsiError> {
    parse_inner(arguments, true)
}
fn parse_inner(
    arguments: &[OsString],
    allow_assets: bool,
) -> Result<(HttpConfig, Option<rsi_web_control::Assets>), RsiError> {
    if rsi_counters::observe!(Budgets, arguments.len() > 32)
        || arguments
            .iter()
            .map(|arg| arg.as_encoded_bytes().len())
            .sum::<usize>()
            > 64 * 1024
    {
        return Err(invalid("Serve arguments exceed their count or byte bound"));
    }
    let mut bind: Option<SocketAddr> = None;
    let mut origin = None;
    let mut certificate: Option<PathBuf> = None;
    let mut key = None;
    let mut development = false;
    let mut assets = None;
    let mut args = arguments.iter().cloned();
    while let Some(arg) = args.next() {
        match utf8(arg)?.as_str() {
            "--assets" if allow_assets => {
                let path = path_value(&mut args, "--assets")?;
                if !path.is_absolute()
                    || rsi_counters::observe!(Budgets, path.as_os_str().len() > 16 * 1024)
                {
                    return Err(invalid("--assets requires an absolute bounded directory"));
                }
                set_option(
                    &mut assets,
                    rsi_web_control::Assets::Directory { path },
                    "--assets",
                )?;
            }
            "--bind" => set_option(
                &mut bind,
                string_value(&mut args, "--bind")?
                    .parse()
                    .map_err(invalid)?,
                "--bind",
            )?,
            "--origin" => set_option(
                &mut origin,
                string_value(&mut args, "--origin")?,
                "--origin",
            )?,
            "--tls-certificate" => set_option(
                &mut certificate,
                path_value(&mut args, "--tls-certificate")?,
                "--tls-certificate",
            )?,
            "--tls-key" => set_option(&mut key, path_value(&mut args, "--tls-key")?, "--tls-key")?,
            "--dev-http" => set_flag(&mut development, "--dev-http")?,
            option => return Err(invalid(format!("unknown Serve option: {option}"))),
        }
    }
    let tls = match (certificate, key) {
        (Some(certificate), Some(key)) => {
            if certificate.to_str().is_none() || key.to_str().is_none() {
                return Err(invalid("Serve TLS paths must be valid UTF-8"));
            }
            Some(TlsFiles { certificate, key })
        }
        (None, None) => None,
        _ => {
            return Err(invalid(
                "--tls-certificate and --tls-key must be supplied together",
            ));
        }
    };
    let config = HttpConfig {
        bind: bind.ok_or_else(|| invalid("Serve requires --bind ADDRESS"))?,
        public_origin: origin.ok_or_else(|| invalid("Serve requires --origin ORIGIN"))?,
        tls,
        allow_loopback_http: development,
    };
    config.validate().map_err(invalid)?;
    Ok((config, assets))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(unix)]
    fn tls_paths_must_fit_the_http_child_configuration() {
        use std::os::unix::ffi::OsStringExt;
        let mut args = vec![
            "--bind".into(),
            "127.0.0.1:0".into(),
            "--origin".into(),
            "https://localhost".into(),
            "--tls-certificate".into(),
            "cert".into(),
            "--tls-key".into(),
        ];
        args.push(OsString::from_vec(vec![0xff]));
        assert!(parse(&args).unwrap_err().to_string().contains("TLS paths"));
    }

    #[test]
    fn product_serve_assets_are_explicit_absolute_and_unique() {
        let base = [
            "--bind",
            "127.0.0.1:0",
            "--origin",
            "http://127.0.0.1",
            "--dev-http",
        ];
        let mut arguments = base.map(OsString::from).to_vec();
        assert!(parse_product(&arguments).unwrap().1.is_none());
        let path = if cfg!(windows) {
            "C:/bundle"
        } else {
            "/bundle"
        };
        arguments.extend([OsString::from("--assets"), OsString::from(path)]);
        assert!(matches!(
            parse_product(&arguments).unwrap().1,
            Some(rsi_web_control::Assets::Directory { .. })
        ));
        assert!(
            parse(&arguments).is_err(),
            "embedded SDK assets are composed explicitly"
        );
        arguments.extend([OsString::from("--assets"), OsString::from(path)]);
        assert!(parse_product(&arguments).is_err());
        arguments.truncate(base.len());
        arguments.extend([OsString::from("--assets"), OsString::from("relative")]);
        assert!(parse_product(&arguments).is_err());
    }
}
