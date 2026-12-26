//! Questions on a terminal. `create pipeline` asks only for a required value no flag gave (every
//! value with `--interactive`); a secret is asked as a reference, never as the secret. At every
//! question `?` explains it and `<` goes back to the one before ([`Stepping`]).

/// How many times one question is asked before the command gives up.
pub(in crate::commands) const MAX_ATTEMPTS: usize = 3;

/// Where questions go and answers come from. A terminal in production, a script in tests.
pub(in crate::commands) trait Prompter {
    /// Show `question` and return the answer line without its line break, or `None` when input ended.
    fn ask(&mut self, question: &str) -> Option<String>;
    /// Show a line of information; nothing is read.
    fn tell(&mut self, line: &str);
    /// [`Self::ask`] without showing what is typed; `None` also where that cannot be done.
    fn ask_hidden(&mut self, _question: &str) -> Option<String> {
        None
    }
    /// What `?` says of the questions asked from now on.
    fn explain(&mut self, _help: &str) {}
    /// The command that gives the answers so far without questions.
    fn keep(&mut self, _command: String) {}
    /// Whether the person went back: nothing may be written from these answers.
    fn abandoned(&self) -> bool {
        false
    }
}

/// Questions on standard error and answers from standard input, so standard output stays the command.
pub(in crate::commands) struct Terminal;

impl Prompter for Terminal {
    fn ask(&mut self, question: &str) -> Option<String> {
        use std::io::{BufRead, Write};
        eprint!("{question} ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end_matches(['\n', '\r']).to_owned()),
        }
    }
    fn tell(&mut self, line: &str) {
        eprintln!("{line}");
    }
    #[cfg(unix)]
    fn ask_hidden(&mut self, question: &str) -> Option<String> {
        use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};
        let stdin = std::io::stdin();
        let before = tcgetattr(&stdin).ok()?;
        let mut quiet = before.clone();
        quiet.local_flags.remove(LocalFlags::ECHO);
        tcsetattr(&stdin, SetArg::TCSANOW, &quiet).ok()?;
        let answer = self.ask(question);
        let _ = tcsetattr(&stdin, SetArg::TCSANOW, &before);
        // The Enter that ended the answer was not shown either.
        self.tell("");
        answer
    }
}

/// `message`, and the name of `known` that `written` most likely misspells.
pub(in crate::commands) fn or_near<'a>(
    message: impl Into<String>,
    written: &str,
    known: impl IntoIterator<Item = &'a str>,
) -> String {
    let message = message.into();
    match clyote_core::nearest_name(written, known) {
        Some(near) => format!("{message}. Did you mean {near}?"),
        None => message,
    }
}

/// Questions a person can step back through. `<` ends the run of the command, which starts again
/// and takes the answers before the last without asking; it writes its files only at the end, so
/// nothing is left of the run that was stepped out of. `?` explains the question.
pub(in crate::commands) struct Stepping<'a> {
    inner: &'a mut dyn Prompter,
    /// Each question answered, with its answer.
    answers: Vec<(String, String)>,
    /// How many of `answers` this run of the command has taken.
    taken: usize,
    help: String,
    back: bool,
    greeted: bool,
    command: Option<String>,
}

impl<'a> Stepping<'a> {
    pub(in crate::commands) fn new(inner: &'a mut dyn Prompter) -> Self {
        Self {
            inner,
            answers: Vec::new(),
            taken: 0,
            help: String::new(),
            back: false,
            greeted: false,
            command: None,
        }
    }

    /// Whether the person went back, so the command is to run again.
    pub(in crate::commands) fn again(&mut self) -> bool {
        self.taken = 0;
        std::mem::take(&mut self.back)
    }

    /// The command that gives the answers so far, when a question was answered.
    pub(in crate::commands) fn so_far(&self) -> Option<&str> {
        self.command.as_deref().filter(|_| !self.answers.is_empty())
    }

    fn forget(&mut self, question: &str) {
        while self
            .answers
            .last()
            .is_some_and(|(asked, _)| asked == question)
        {
            self.answers.pop();
        }
    }

    /// Whether there is a question before `question` to go back to, which is then to be asked.
    fn step_back(&mut self, question: &str) -> bool {
        // The answers this question already refused go with it.
        self.forget(question);
        let Some((before, _)) = self.answers.last().cloned() else {
            self.taken = 0;
            self.inner.tell("  There is no question before this one.");
            return false;
        };
        self.forget(&before);
        self.back = true;
        true
    }
}

impl Prompter for Stepping<'_> {
    fn ask(&mut self, question: &str) -> Option<String> {
        if self.back {
            return None;
        }
        match self.answers.get(self.taken) {
            Some((asked, answer)) if asked == question => {
                self.taken += 1;
                return Some(answer.clone());
            }
            // Another question than before: what follows is asked again.
            Some(_) => self.answers.truncate(self.taken),
            None => {}
        }
        if !std::mem::replace(&mut self.greeted, true) {
            self.inner
                .tell("At any question, ? explains it and < goes back to the one before.");
        }
        loop {
            let answer = self.inner.ask(question)?;
            match answer.trim() {
                "?" => {
                    let help = self.help.clone();
                    self.inner.tell(&help);
                }
                "<" => {
                    if self.step_back(question) {
                        return None;
                    }
                }
                _ => {
                    self.answers.push((question.to_owned(), answer.clone()));
                    self.taken = self.answers.len();
                    return Some(answer);
                }
            }
        }
    }

    /// A key typed is not kept: it is in `.env`, so it is not asked for again.
    fn ask_hidden(&mut self, question: &str) -> Option<String> {
        if self.back {
            return None;
        }
        loop {
            let answer = self.inner.ask_hidden(question)?;
            match answer.trim() {
                "?" => {
                    let help = self.help.clone();
                    self.inner.tell(&help);
                }
                "<" => {
                    if self.step_back(question) {
                        return None;
                    }
                }
                _ => return Some(answer),
            }
        }
    }

    fn tell(&mut self, line: &str) {
        // What was told before the questions taken again was read then.
        if !self.back && self.taken >= self.answers.len() {
            self.inner.tell(line);
        }
    }

    fn explain(&mut self, help: &str) {
        help.clone_into(&mut self.help);
    }

    fn keep(&mut self, command: String) {
        self.command = Some(command);
    }

    fn abandoned(&self) -> bool {
        self.back
    }
}

/// A question that gives up on end of input, and after `MAX_ATTEMPTS` answers `check` refused.
/// `help` is what `?` says of it.
pub(in crate::commands) fn ask_with_attempts<T>(
    prompter: &mut dyn Prompter,
    question: &str,
    help: &str,
    eof_message: &str,
    mut check: impl FnMut(&str) -> Result<T, String>,
) -> Result<T, String> {
    prompter.explain(help);
    for _ in 0..MAX_ATTEMPTS {
        let Some(answer) = prompter.ask(question) else {
            return Err(eof_message.to_owned());
        };
        match check(answer.trim()) {
            Ok(value) => return Ok(value),
            Err(reason) => prompter.tell(&format!("  {reason}")),
        }
    }
    Err(format!(
        "no valid answer to {question:?} after {MAX_ATTEMPTS} attempts"
    ))
}

#[cfg(test)]
#[path = "../../../tests/unit/commands/pipeline/interactive/tests.rs"]
mod tests;
