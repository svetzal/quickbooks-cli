//! `qbo setup`: this machine's identity towards the auth broker.
use anyhow::{Context, Result};
use ring::{
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};

use crate::{
    app::App,
    broker::{BrokerUrl, OPERATOR_KEY},
};

pub struct Setup {
    pub broker_url: Option<String>,
    pub rotate: bool,
}

/// 256 random bits as hexadecimal text, which is what the broker hashes.
pub fn new_operator_key() -> Result<String> {
    let mut bytes = [0_u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("the system could not supply random bytes"))?;
    Ok(hex(&bytes))
}

pub fn run(app: &App, setup: Setup, new_key: impl FnOnce() -> Result<String>) -> Result<String> {
    let given: Option<BrokerUrl> = setup
        .broker_url
        .map(|url| url.parse().context("--broker-url is not usable"))
        .transpose()?;
    let _held = app.locks.lock("operator-key")?;
    let url = app.update_config(|config| {
        if let Some(url) = given {
            config.broker_url = Some(url.to_string());
        }
        config
            .broker_url
            .clone()
            .context("name the broker: `qbo setup --broker-url URL`")
    })?;
    let existing = app.secrets.get(OPERATOR_KEY)?;
    let (key, news) = match existing {
        Some(key) if !setup.rotate => (key, "Kept the operator key that was already stored."),
        previous => {
            let key = new_key()?;
            app.secrets.set(OPERATOR_KEY, &key)?;
            let news = if previous.is_some() {
                "Replaced the operator key. The broker refuses this machine until you deploy the \
                 new fingerprint; remove the old one."
            } else {
                "Created an operator key and stored it in the platform secret store."
            };
            (key, news)
        }
    };
    Ok(format!(
        "{news}\n\n\
         Broker:       {url}\n\
         Fingerprint:  {}\n\n\
         Add the fingerprint to OPERATOR_KEY_SHA256S in the broker's deploy.env, separated from \
         others by a comma, and deploy the broker. The fingerprint is not secret.",
        fingerprint(&key)
    ))
}

fn fingerprint(key: &str) -> String {
    hex(digest(&SHA256, key.as_bytes()).as_ref())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::Machine;

    fn setup(url: Option<&str>, rotate: bool) -> Setup {
        Setup {
            broker_url: url.map(Into::into),
            rotate,
        }
    }

    #[test]
    fn setup_stores_a_key_and_shows_only_its_fingerprint() {
        let machine = Machine::new();
        let output = run(
            &machine.app(),
            setup(Some("https://broker.invalid/"), false),
            || Ok("abc".into()),
        )
        .unwrap();
        // The published SHA-256 test vector for "abc".
        assert!(
            output.contains("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            "{output}"
        );
        assert!(output.contains("OPERATOR_KEY_SHA256S"));
        assert!(!output.contains("abc"));
        assert_eq!(
            machine.config.saved.borrow().broker_url.as_deref(),
            Some("https://broker.invalid")
        );
        assert_eq!(machine.secrets.entries.borrow()[OPERATOR_KEY], "abc");
    }

    #[test]
    fn an_existing_key_survives_unless_rotation_is_asked_for() {
        let machine = Machine::set_up();
        let output = run(&machine.app(), setup(None, false), || {
            panic!("must not create a key")
        })
        .unwrap();
        assert!(output.contains("Kept"));
        assert!(!output.contains("placeholder"));
        let kept = fingerprint("test-operator-placeholder");
        assert!(output.contains(&kept));

        let output = run(&machine.app(), setup(None, true), || {
            Ok("replacement-placeholder".into())
        })
        .unwrap();
        assert!(output.contains("Replaced"));
        assert!(!output.contains(&kept) && !output.contains("placeholder"));
    }

    #[test]
    fn a_broker_is_required_and_must_be_https() {
        let machine = Machine::new();
        for url in [None, Some("http://broker.invalid")] {
            let result = run(&machine.app(), setup(url, false), || Ok("key".into()));
            assert!(result.is_err());
            assert!(machine.secrets.entries.borrow().is_empty());
        }
    }

    #[test]
    fn a_generated_key_has_256_bits() {
        let key = new_operator_key().unwrap();
        assert_eq!(key.len(), 64);
        assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}
