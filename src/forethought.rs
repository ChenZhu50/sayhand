//! Some of what the user wants is better thought through before the first step. With Live at the door that is for Live to say. In every other
//! case a small question of its own is asked about it, without a picture and at the same time as the one about the first step: where there is
//! nothing to think about, nobody has waited for it.
use super::*;

/// What is shorter needs no plan: so many Chinese characters, or half as many words.
const LONG: usize = 12;
/// After so many steps it is too late for one.
const UNDER_WAY: usize = 3;

pub struct Weighed {
    pub(super) task: u64,
    /// So many steps had been taken by then.
    pub(super) steps: usize,
    pub(super) ms: u64,
    pub(super) hard: Result<bool, String>,
}

fn length(words: &str) -> usize {
    let others = words.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).count();
    words.chars().filter(|c| !c.is_ascii() && c.is_alphanumeric()).count() + 2 * others
}

impl Agent {
    /// Ask whether what was said since the last time needs a plan, once all of it is there.
    pub(super) fn weigh(&mut self) {
        // what is typed does not come to Live
        let by_live = matches!(self.hearing, Hearing::Always { .. }) && !self.quiet && !self.task.whole;
        let words = self.task.since(self.task.weighed);
        if by_live || self.task.open || self.task.think || self.cfg.provider.think == "none" || self.vision.ponders() || length(words) < LONG {
            return;
        }
        let words = words.trim().to_string();
        let Some(hold) = self.ledger.hold(crate::afterwards::writer(&self.vision.provider, &self.vision.auth), "", 0) else { return };
        self.task.weighed = self.task.heard.len();
        let (vision, tx, task, steps) = (self.vision.clone(), self.tx.clone(), self.task.id, self.task.steps.len());
        tokio::spawn(async move {
            let t0 = Instant::now();
            let hard = vision.hard(&words, hold).await;
            let _ = tx.send(Ev::Weighed(Weighed { task, steps, ms: t0.elapsed().as_millis() as u64, hard }));
        });
    }

    /// It needs one: whoever has not begun yet begins by thinking, and otherwise the next step is thought about.
    pub(super) fn on_weighed(&mut self, w: Weighed) {
        self.log.ev("weighed", json!({"ms": w.ms, "hard": w.hard.as_ref().ok(), "error": w.hard.as_ref().err()}));
        let t = &mut self.task;
        if w.hard != Ok(true) || w.task != t.id || t.finished.is_some() || t.steps.len().saturating_sub(w.steps) > UNDER_WAY {
            return;
        }
        t.think = true;
        if self.acting.is_some() || self.marking.is_some() || self.flights.values().any(|f| !f.quick && (f.got || f.used)) {
            return;
        }
        // whether it is wanted at all may still be open: see `open_mic`
        let Some(waits) = self.flights.values().find(|f| !f.quick && !f.looks()).map(|f| f.ahead.is_some()) else { return };
        self.drop_flights(|f| !f.quick && !f.looks());
        let before = self.counter;
        self.ask(if waits { AHEAD } else { "speech" });
        if waits {
            self.flights.iter_mut().filter(|(id, f)| **id > before && !f.quick).for_each(|(_, f)| f.ahead = Some(vec![]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_long_a_request_is() {
        assert_eq!((length("打开记事本。"), length("open the notepad"), length("用 Excel 做一张表")), (5, 6, 7));
        assert!(length("查一下明天去上海的高铁，挑最便宜的那班") >= LONG && length("compare these two laptops and write it down") >= LONG);
    }
}
