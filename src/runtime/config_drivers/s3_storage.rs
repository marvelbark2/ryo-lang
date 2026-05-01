//! S3-compatible object storage driver for `config storage { driver: "s3" }`.

use std::collections::BTreeSet;
use std::path::{Component, Path};

use aws_config::BehaviorVersion;
use aws_credential_types::{Credentials, provider::SharedCredentialsProvider};
use aws_sdk_s3::{Client, error::ProvideErrorMetadata, error::SdkError, primitives::ByteStream};

use crate::runtime::{config_registry::ConfigService, value::Value};

const DEFAULT_REGION: &str = "us-east-1";

#[derive(Debug, Clone)]
struct S3StorageConfig {
    bucket: String,
    region: String,
    endpoint: Option<String>,
    access_key: Option<String>,
    secret_key: Option<String>,
    session_token: Option<String>,
    prefix: Option<String>,
    path_style: bool,
}

impl S3StorageConfig {
    fn from_service(svc: &ConfigService) -> Result<Self, String> {
        let endpoint = svc
            .get_str("endpoint")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let access_key = svc
            .get_str("access_key")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let secret_key = svc
            .get_str("secret_key")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let session_token = svc
            .get_str("session_token")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);

        match (access_key.is_some(), secret_key.is_some()) {
            (true, false) | (false, true) => {
                return Err(
                    "storage driver 's3' requires both 'access_key' and 'secret_key' when either is set"
                        .into(),
                );
            }
            _ => {}
        }

        let prefix = svc
            .get_str("prefix")
            .map(|value| normalize_storage_path(value, true))
            .transpose()?
            .filter(|value| !value.is_empty());

        Ok(Self {
            bucket: svc
                .get_str("bucket")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "storage driver 's3' requires a non-empty 'bucket'".to_string())?
                .to_string(),
            region: svc
                .get_str("region")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(DEFAULT_REGION)
                .to_string(),
            endpoint: endpoint.clone(),
            access_key,
            secret_key,
            session_token,
            prefix,
            path_style: svc
                .get_bool("path_style")
                .or_else(|| svc.get_bool("force_path_style"))
                .unwrap_or(endpoint.is_some()),
        })
    }

    async fn client(&self) -> Result<Client, String> {
        let mut loader = aws_config::defaults(BehaviorVersion::latest())
            .region(aws_sdk_s3::config::Region::new(self.region.clone()));

        if let (Some(access_key), Some(secret_key)) = (&self.access_key, &self.secret_key) {
            let credentials = Credentials::new(
                access_key,
                secret_key,
                self.session_token.clone(),
                None,
                "ryo-config-storage",
            );
            loader = loader.credentials_provider(SharedCredentialsProvider::new(credentials));
        }

        let shared_config = loader.load().await;
        let mut builder =
            aws_sdk_s3::config::Builder::from(&shared_config).force_path_style(self.path_style);
        if let Some(endpoint) = &self.endpoint {
            builder = builder.endpoint_url(endpoint.clone());
        }
        Ok(Client::from_conf(builder.build()))
    }

    fn object_key(&self, file_path: &str) -> Result<String, String> {
        let relative = normalize_storage_path(file_path, false)?;
        Ok(join_storage_key(self.prefix.as_deref(), &relative))
    }

    fn list_prefix(&self, dir_path: &str) -> Result<Option<String>, String> {
        let relative = normalize_storage_path(dir_path, true)?;
        let joined = join_storage_key(self.prefix.as_deref(), &relative);
        if joined.is_empty() {
            Ok(None)
        } else {
            Ok(Some(format!("{}/", joined.trim_end_matches('/'))))
        }
    }
}

pub async fn read(svc: &ConfigService, file_path: &str) -> Result<Value, String> {
    let config = S3StorageConfig::from_service(svc)?;
    let key = config.object_key(file_path)?;
    let client = config.client().await?;
    let response = client
        .get_object()
        .bucket(&config.bucket)
        .key(&key)
        .send()
        .await
        .map_err(|error| {
            format!(
                "storage.read('{file_path}') failed: {}",
                format_sdk_error(&error)
            )
        })?;

    let bytes = response
        .body
        .collect()
        .await
        .map_err(|error| format!("storage.read('{file_path}') failed: {error}"))?
        .into_bytes();
    let content = String::from_utf8(bytes.to_vec())
        .map_err(|_| format!("storage.read('{file_path}') failed: object is not valid UTF-8"))?;
    Ok(Value::str(&content))
}

pub async fn write(svc: &ConfigService, file_path: &str, content: &str) -> Result<Value, String> {
    write_bytes(svc, file_path, content.as_bytes().to_vec()).await
}

pub async fn write_bytes(
    svc: &ConfigService,
    file_path: &str,
    bytes: Vec<u8>,
) -> Result<Value, String> {
    let config = S3StorageConfig::from_service(svc)?;
    let key = config.object_key(file_path)?;
    let client = config.client().await?;
    client
        .put_object()
        .bucket(&config.bucket)
        .key(&key)
        .body(ByteStream::from(bytes))
        .send()
        .await
        .map_err(|error| {
            format!(
                "storage.write('{file_path}') failed: {}",
                format_sdk_error(&error)
            )
        })?;
    Ok(Value::null())
}

pub async fn delete(svc: &ConfigService, file_path: &str) -> Result<Value, String> {
    let config = S3StorageConfig::from_service(svc)?;
    let key = config.object_key(file_path)?;
    let client = config.client().await?;

    if !exists_with_client(&client, &config, file_path).await? {
        return Ok(Value::bool_(false));
    }

    client
        .delete_object()
        .bucket(&config.bucket)
        .key(&key)
        .send()
        .await
        .map_err(|error| {
            format!(
                "storage.delete('{file_path}') failed: {}",
                format_sdk_error(&error)
            )
        })?;
    Ok(Value::bool_(true))
}

pub async fn exists(svc: &ConfigService, file_path: &str) -> Result<Value, String> {
    let config = S3StorageConfig::from_service(svc)?;
    let client = config.client().await?;
    Ok(Value::bool_(
        exists_with_client(&client, &config, file_path).await?,
    ))
}

pub async fn list(svc: &ConfigService, dir_path: &str) -> Result<Value, String> {
    let config = S3StorageConfig::from_service(svc)?;
    let client = config.client().await?;
    let prefix = config.list_prefix(dir_path)?;
    let mut continuation_token: Option<String> = None;
    let mut entries = BTreeSet::new();

    loop {
        let mut request = client
            .list_objects_v2()
            .bucket(&config.bucket)
            .delimiter("/");
        if let Some(prefix) = prefix.as_deref() {
            request = request.prefix(prefix);
        }
        if let Some(token) = continuation_token.as_deref() {
            request = request.continuation_token(token);
        }

        let response = request.send().await.map_err(|error| {
            format!(
                "storage.list('{dir_path}') failed: {}",
                format_sdk_error(&error)
            )
        })?;

        for common_prefix in response.common_prefixes() {
            if let Some(name) = common_prefix
                .prefix()
                .and_then(|value| value.trim_end_matches('/').rsplit('/').next())
                .filter(|value| !value.is_empty())
            {
                entries.insert(name.to_string());
            }
        }

        for object in response.contents() {
            if let Some(name) = object
                .key()
                .and_then(|value| value.rsplit('/').next())
                .filter(|value| !value.is_empty())
            {
                entries.insert(name.to_string());
            }
        }

        if response.is_truncated().unwrap_or(false) {
            continuation_token = response.next_continuation_token().map(ToOwned::to_owned);
            if continuation_token.is_none() {
                break;
            }
        } else {
            break;
        }
    }

    Ok(Value::list(
        entries
            .into_iter()
            .map(|entry| Value::str(&entry))
            .collect(),
    ))
}

async fn exists_with_client(
    client: &Client,
    config: &S3StorageConfig,
    file_path: &str,
) -> Result<bool, String> {
    let key = config.object_key(file_path)?;
    match client
        .head_object()
        .bucket(&config.bucket)
        .key(&key)
        .send()
        .await
    {
        Ok(_) => Ok(true),
        Err(error) if is_missing_object_error(&error) => Ok(false),
        Err(error) => Err(format!(
            "storage.exists('{file_path}') failed: {}",
            format_sdk_error(&error)
        )),
    }
}

fn normalize_storage_path(input: &str, allow_empty: bool) -> Result<String, String> {
    let normalized_input = input.trim().replace('\\', "/");
    if normalized_input.is_empty() || normalized_input == "." {
        return if allow_empty {
            Ok(String::new())
        } else {
            Err("storage path must not be empty".into())
        };
    }

    let mut parts = Vec::new();
    for component in Path::new(&normalized_input).components() {
        match component {
            Component::Normal(segment) => {
                let segment = segment.to_string_lossy();
                if !segment.is_empty() {
                    parts.push(segment.into_owned());
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(format!(
                        "storage path '{}' cannot escape the configured root",
                        input
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!("storage path '{}' must be relative", input));
            }
        }
    }

    if parts.is_empty() {
        if allow_empty {
            Ok(String::new())
        } else {
            Err(format!("storage path '{}' resolves to an empty key", input))
        }
    } else {
        Ok(parts.join("/"))
    }
}

fn join_storage_key(prefix: Option<&str>, key: &str) -> String {
    match (prefix.filter(|value| !value.is_empty()), key.is_empty()) {
        (Some(prefix), true) => prefix.to_string(),
        (Some(prefix), false) => format!("{prefix}/{key}"),
        (None, _) => key.to_string(),
    }
}

fn format_sdk_error<E, R>(error: &SdkError<E, R>) -> String
where
    E: ProvideErrorMetadata,
    R: std::fmt::Debug,
{
    if let Some(service_error) = error.as_service_error() {
        if let Some(message) = service_error.message() {
            return message.to_string();
        }
        if let Some(code) = service_error.code() {
            return code.to_string();
        }
    }
    error.to_string()
}

fn is_missing_object_error<E, R>(error: &SdkError<E, R>) -> bool
where
    E: ProvideErrorMetadata,
    R: std::fmt::Debug,
{
    if let Some(code) = error
        .as_service_error()
        .and_then(|service_error| service_error.code())
    {
        return matches!(code, "NoSuchKey" | "NotFound");
    }

    let rendered = error.to_string().to_ascii_lowercase();
    rendered.contains("nosuchkey")
        || rendered.contains("specified key does not exist")
        || rendered.contains("object not found")
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_REGION, S3StorageConfig, join_storage_key, normalize_storage_path};

    #[test]
    fn normalizes_relative_object_keys() {
        assert_eq!(
            normalize_storage_path("images\\avatars/../cat.png", false).unwrap(),
            "images/cat.png"
        );
        assert_eq!(normalize_storage_path(".", true).unwrap(), "");
    }

    #[test]
    fn rejects_absolute_and_escaping_paths() {
        assert!(normalize_storage_path("../secrets.txt", false).is_err());
        assert!(normalize_storage_path("/etc/passwd", false).is_err());
    }

    #[test]
    fn applies_prefix_to_object_keys_and_lists() {
        let config = S3StorageConfig {
            bucket: "uploads".into(),
            region: DEFAULT_REGION.into(),
            endpoint: Some("http://127.0.0.1:9000".into()),
            access_key: Some("minioadmin".into()),
            secret_key: Some("minioadmin".into()),
            session_token: None,
            prefix: Some("app-assets".into()),
            path_style: true,
        };

        assert_eq!(
            config.object_key("avatars/me.txt").unwrap(),
            "app-assets/avatars/me.txt"
        );
        assert_eq!(config.list_prefix(".").unwrap(), Some("app-assets/".into()));
        assert_eq!(join_storage_key(Some("app-assets"), ""), "app-assets");
    }
}
