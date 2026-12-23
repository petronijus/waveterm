//! Which address in the store is news. A page that goes from one address to
//! the next puts both there, and hears of the first one when it is at the
//! second already: it must not go back.

use std::collections::VecDeque;

#[derive(Default)]
pub struct Echoes {
    /// Sent to the store, which has not repeated them yet.
    told: VecDeque<String>,
    /// What the store had last.
    settled: String,
}

impl Echoes {
    pub fn new(stored: &str) -> Self {
        Self { told: VecDeque::new(), settled: stored.into() }
    }

    pub fn tell(&mut self, url: &str) {
        self.told.push_back(url.into());
    }

    /// Whether somebody else put it there. It also comes with every change of
    /// something else in the metadata.
    pub fn is_news(&mut self, url: &str) -> bool {
        if url == self.settled {
            return false;
        }
        self.settled = url.into();
        match self.told.iter().position(|told| told == url) {
            Some(at) => {
                self.told.drain(..=at);
                false
            }
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Echoes;

    #[test]
    fn only_what_others_put_there_is_news() {
        let mut echoes = Echoes::new("a");
        echoes.tell("b");
        echoes.tell("c");
        for url in ["a", "b", "b", "c", "c"] {
            assert!(!echoes.is_news(url), "{url}");
        }
        assert!(echoes.is_news("b"), "somebody wants to go back");
        assert!(!echoes.is_news("b"));
        assert!(echoes.is_news(""));
    }
}
