use crate::{
    clock::Clock, config::ConfigStore, console::Console, files::Files, http::Transport,
    locks::Locks, secrets::SecretStore,
};

/// Everything outside the process, so each command can be tested without it.
pub struct App<'a> {
    pub secrets: &'a dyn SecretStore,
    pub config: &'a dyn ConfigStore,
    pub locks: &'a dyn Locks,
    pub clock: &'a dyn Clock,
    pub console: &'a dyn Console,
    pub files: &'a dyn Files,
    pub broker_http: &'a dyn Transport,
    pub accounting_http: &'a dyn Transport,
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{
        broker::OPERATOR_KEY,
        clock::tests::FakeClock,
        company::{
            Connection,
            tests::{alias, connection},
        },
        config::{CompanyRecord, QboEnvironment, tests::FakeConfig},
        console::tests::FakeConsole,
        files::tests::FakeFiles,
        http::tests::Fake,
        locks::tests::FakeLocks,
        secrets::tests::FakeSecrets,
    };

    /// A machine with nothing real behind it.
    pub struct Machine {
        pub secrets: FakeSecrets,
        pub config: FakeConfig,
        pub locks: FakeLocks,
        pub clock: FakeClock,
        pub console: FakeConsole,
        pub files: FakeFiles,
        pub broker: Fake,
        pub accounting: Fake,
    }

    pub const NOW: u64 = 1_000;
    pub const PRODUCTION_REALM: &str = "9876543210";

    impl Machine {
        pub fn new() -> Self {
            Self {
                secrets: FakeSecrets::default(),
                config: FakeConfig::default(),
                locks: FakeLocks::default(),
                clock: FakeClock::at(NOW),
                console: FakeConsole::default(),
                files: FakeFiles::default(),
                broker: Fake::default(),
                accounting: Fake::default(),
            }
        }

        /// A machine that has run `qbo setup`.
        pub fn set_up() -> Self {
            let machine = Self::new();
            machine.config.saved.borrow_mut().broker_url = Some("https://broker.invalid".into());
            machine
                .secrets
                .set(OPERATOR_KEY, "test-operator-placeholder")
                .unwrap();
            machine
        }

        /// A machine with one company, `acme`, whose books are real.
        pub fn with_production_company() -> Self {
            Self::set_up().with_company(
                "acme",
                &Connection {
                    environment: QboEnvironment::Production,
                    ..connection(PRODUCTION_REALM)
                },
            )
        }

        pub fn with_company(self, name: &str, connection: &Connection) -> Self {
            self.config.saved.borrow_mut().companies.insert(
                alias(name),
                CompanyRecord {
                    environment: connection.environment,
                    connected: true,
                    invitation_expires_at: None,
                },
            );
            self.app()
                .store_connection(&alias(name), connection)
                .unwrap();
            self
        }

        pub fn app(&self) -> App<'_> {
            App {
                secrets: &self.secrets,
                config: &self.config,
                locks: &self.locks,
                clock: &self.clock,
                console: &self.console,
                files: &self.files,
                broker_http: &self.broker,
                accounting_http: &self.accounting,
            }
        }

        pub fn record(&self, name: &str) -> Option<CompanyRecord> {
            self.config
                .saved
                .borrow()
                .companies
                .get(&alias(name))
                .cloned()
        }

        pub fn stored(&self, name: &str) -> Option<Connection> {
            self.app().connection(&alias(name)).unwrap()
        }

        pub fn notices(&self) -> String {
            self.console.notices.borrow().join("\n")
        }
    }

    pub const SANDBOX: QboEnvironment = QboEnvironment::Sandbox;
}
