use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Context, Result};

/// The person at the keyboard, and the messages meant for them rather than for a pipe.
pub trait Console {
    /// True when a person can read a question and type an answer.
    fn interactive(&self) -> bool;
    fn ask(&self, question: &str) -> Result<String>;
    /// Prints one message to stderr.
    fn notice(&self, message: &str);
    fn open_browser(&self, url: &str) -> Result<()>;
}

pub struct Terminal;

impl Console for Terminal {
    fn interactive(&self) -> bool {
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
    }

    fn ask(&self, question: &str) -> Result<String> {
        eprint!("{question}");
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut answer)
            .context("could not read the answer")?;
        Ok(answer.trim().to_owned())
    }

    fn notice(&self, message: &str) {
        eprintln!("{message}");
    }

    fn open_browser(&self, url: &str) -> Result<()> {
        open::that(url).context("could not open a browser")
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A console whose answer is decided in advance. `None` means nobody is there.
    #[derive(Default)]
    pub struct FakeConsole {
        pub answer: RefCell<Option<String>>,
        pub notices: RefCell<Vec<String>>,
        pub opened: RefCell<Vec<String>>,
    }

    impl Console for FakeConsole {
        fn interactive(&self) -> bool {
            self.answer.borrow().is_some()
        }

        fn ask(&self, question: &str) -> Result<String> {
            self.notice(question);
            self.answer
                .borrow()
                .clone()
                .context("asked a question with nobody at the terminal")
        }

        fn notice(&self, message: &str) {
            self.notices.borrow_mut().push(message.to_owned());
        }

        fn open_browser(&self, url: &str) -> Result<()> {
            self.opened.borrow_mut().push(url.to_owned());
            Ok(())
        }
    }
}
