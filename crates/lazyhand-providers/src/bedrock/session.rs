use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use aws_config::Region;
use aws_credential_types::Credentials;
use aws_sdk_sts::{Client, Config, types::Tag};

pub(crate) fn validate(role: Option<&str>, tags: &BTreeMap<String, String>) -> Result<(), String> {
    let Some(arn) = role else {
        return if tags.is_empty() {
            Ok(())
        } else {
            Err(
                "Bedrock session_tags require role_arn; existing credentials cannot be retagged"
                    .into(),
            )
        };
    };
    let (account, path) = arn
        .strip_prefix("arn:aws:iam::")
        .or_else(|| arn.strip_prefix("arn:aws-us-gov:iam::"))
        .and_then(|s| s.split_once(":role/"))
        .ok_or("set a Bedrock role_arn such as arn:aws:iam::123456789012:role/Bedrock")?;
    if account.len() != 12
        || !account.bytes().all(|c| c.is_ascii_digit())
        || arn.len() > 2048
        || path.split('/').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_+=,.@-".contains(&b))
        })
    {
        return Err("invalid Bedrock role_arn".into());
    }
    if tags.len() > 50 {
        return Err("AWS STS accepts at most 50 session tags".into());
    }
    let mut keys = BTreeSet::new();
    let allowed = |c: char| c.is_alphanumeric() || " _.:/=+-@".contains(c);
    for (key, value) in tags {
        let lower = key.to_lowercase();
        if key.trim().is_empty()
            || key.chars().count() > 128
            || !key.chars().all(allowed)
            || lower.starts_with("aws:")
            || !keys.insert(lower)
        {
            return Err("invalid, duplicate or reserved AWS session tag key".into());
        }
        if value.chars().count() > 256 || !value.chars().all(allowed) {
            return Err("invalid AWS session tag value (maximum 256 characters)".into());
        }
    }
    Ok(())
}

pub(super) struct Session {
    pub host: String,
    pub role_arn: String,
    pub tags: BTreeMap<String, String>,
}

impl Session {
    pub async fn assume(
        &self,
        region: &str,
        source: Credentials,
        #[cfg(test)] test_transport: Option<&str>,
    ) -> Result<Credentials, String> {
        let endpoint = format!("https://{}", self.host);
        #[cfg(test)]
        let endpoint = test_transport.unwrap_or(&endpoint);
        let config = Config::builder()
            .behavior_version_latest()
            .region(Region::new(region.to_owned()))
            .endpoint_url(endpoint)
            .credentials_provider(source)
            .build();
        let mut request = Client::from_conf(config)
            .assume_role()
            .role_arn(&self.role_arn)
            .role_session_name(format!("lazyhand-{}", uuid::Uuid::new_v4()));
        for (key, value) in &self.tags {
            let tag = Tag::builder()
                .key(key)
                .value(value)
                .build()
                .map_err(|_| "invalid AWS session tag")?;
            request = request.tags(tag);
        }
        let response = request.send().await.map_err(|_| {
            "Bedrock role assumption failed; check the role trust policy, sts:AssumeRole and sts:TagSession permissions"
        })?;
        let issued = response
            .credentials()
            .ok_or("AWS STS returned no credentials")?;
        let expiry = SystemTime::try_from(*issued.expiration())
            .map_err(|_| "invalid AWS STS session expiration")?;
        if expiry <= SystemTime::now() || issued.session_token().is_empty() {
            return Err("AWS STS returned an expired or incomplete session".into());
        }
        Ok(Credentials::new(
            issued.access_key_id(),
            issued.secret_access_key(),
            Some(issued.session_token().to_owned()),
            Some(expiry),
            "LazyhandBedrockRole",
        ))
    }
}
