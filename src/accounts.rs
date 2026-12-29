//! What the settings window shows and changes: whose hand works and whose ear listens, the accounts behind them, and how the user is heard.
//! Everything else is in the settings file. Keys are kept apart from it, see `key::Safe`, and so is what is known about the user, see `memory`.
use crate::config::{Api, AuthMode, CUSTOM, Config, DEEPSEEK, Ear, FAST, Lang, OPENAI, Provider, STANDARD, Speed, with_line};
use crate::key::{Key, Safe};
use crate::memory::{self, Memory};
use crate::prompts::{Home, read_text, write_text};
use crate::trouble::Trouble;
use crate::ui::t;
use crate::{chatgpt, keys};
use anyhow::{Context, Result, anyhow};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::time::Duration;

/// The two things there are to choose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    /// Who looks at the screen and works the mouse and the keyboard.
    Work,
    /// Who writes down what the user says.
    Hear,
}

impl Side {
    pub fn named(s: &str) -> Option<Self> {
        [Self::Work, Self::Hear].into_iter().find(|x| x.name() == s)
    }

    pub fn name(self) -> &'static str {
        if self == Self::Work { "work" } else { "hear" }
    }

    /// Where the user's own service of this kind stands in the settings.
    fn section(self) -> &'static str {
        if self == Self::Work { "provider.custom" } else { "transcribe.custom" }
    }
}

/// The accounts, as the page of the window calls them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Who {
    DeepSeek,
    /// A ChatGPT plan. It does not pay for speech.
    Plan,
    /// A key for OpenAI's API.
    Api,
    /// A service of the user's own: one that works, and another one that hears.
    Custom,
}

impl Who {
    pub fn named(s: &str) -> Option<Self> {
        [Self::DeepSeek, Self::Plan, Self::Api, Self::Custom].into_iter().find(|w| w.name() == s)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::DeepSeek => "deepseek",
            Self::Plan => "plan",
            Self::Api => "api",
            Self::Custom => CUSTOM,
        }
    }

    /// The name of its provider in the settings.
    fn provider(self) -> &'static str {
        match self {
            Self::DeepSeek => DEEPSEEK,
            Self::Plan | Self::Api => OPENAI,
            Self::Custom => CUSTOM,
        }
    }

    fn ear(self) -> Option<Ear> {
        match self {
            Self::DeepSeek => Some(Ear::DeepSeek),
            Self::Plan => None,
            Self::Api => Some(Ear::OpenAi),
            Self::Custom => Some(Ear::Custom),
        }
    }

    fn of(ear: Ear) -> Self {
        match ear {
            Ear::OpenAi => Self::Api,
            Ear::DeepSeek => Self::DeepSeek,
            Ear::Custom => Self::Custom,
        }
    }
}

/// Which accounts there are.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Has {
    deepseek: bool,
    plan: bool,
    api: bool,
    /// The user's own service that works. Whether it wants a key is its own business.
    hand: bool,
    /// Who could hear: OpenAI, DeepSeek, and the user's own service for that.
    ears: [bool; 3],
}

impl Has {
    fn of(cfg: &Config) -> Self {
        let key = |api: &str| cfg.named(api).is_ok_and(|p| cfg.key(&p.key_env).is_ok());
        // it may have been given a key of its own
        let speech = |e: Ear| cfg.transcriber_of(e).is_ok_and(|x| cfg.key(&x.key_env).is_ok());
        Self { deepseek: key(DEEPSEEK), plan: chatgpt::signed_in(), api: key(OPENAI), hand: Own::of(cfg, Side::Work).is_some(), ears: [speech(Ear::OpenAi), speech(Ear::DeepSeek), Own::of(cfg, Side::Hear).is_some()] }
    }

    fn has(&self, side: Side, who: Who) -> bool {
        let ear = |e: Ear| self.ears[e as usize];
        match who {
            _ if side == Side::Hear => who.ear().is_some_and(ear),
            Who::DeepSeek => self.deepseek,
            Who::Plan => self.plan,
            Who::Api => self.api,
            Who::Custom => self.hand,
        }
    }

    /// Who can do it, now that this account is gone. The most similar one first.
    fn instead(&self, side: Side, gone: Who) -> Option<Who> {
        let order = match gone {
            Who::Plan => [Who::Api, Who::DeepSeek, Who::Custom],
            Who::Api => [Who::Plan, Who::DeepSeek, Who::Custom],
            Who::DeepSeek => [Who::Plan, Who::Api, Who::Custom],
            Who::Custom => [Who::Plan, Who::Api, Who::DeepSeek],
        };
        order.into_iter().find(|w| self.has(side, *w))
    }
}

/// A service of the user's own.
#[derive(Clone, Debug, PartialEq)]
pub struct Own {
    pub url: String,
    pub model: String,
    /// The name its key is kept under, if it has one.
    pub key_env: String,
}

impl Own {
    fn of(cfg: &Config, side: Side) -> Option<Self> {
        let own = match side {
            Side::Work => cfg.named(CUSTOM).ok().map(|p| Self { url: p.url, model: p.model, key_env: p.key_env }),
            Side::Hear => cfg.transcriber_of(Ear::Custom).ok().map(|t| Self { url: t.url, model: t.model, key_env: t.key_env }),
        };
        own.filter(|o| !o.url.trim().is_empty() && !o.model.trim().is_empty())
    }

    /// Both addresses lead to the same place. A key may go nowhere else.
    fn same_place(&self, url: &str) -> bool {
        let at = |u: &str| reqwest::Url::parse(u.trim()).ok().map(|u| u.origin());
        at(url).is_some_and(|o| o.is_tuple() && at(&self.url) == Some(o))
    }

    fn host(&self) -> String {
        reqwest::Url::parse(self.url.trim()).ok().and_then(|u| Some(u.host_str()?.to_string() + &u.port().map_or(String::new(), |p| format!(":{p}")))).unwrap_or_default()
    }
}

/// The account this provider needs. One the user has named needs its own key.
fn needs(p: &Provider) -> Who {
    match (p.api, p.auth) {
        _ if p.name == CUSTOM => Who::Custom,
        (Api::Custom, _) => Who::Custom,
        (Api::DeepSeek, _) => Who::DeepSeek,
        (Api::OpenAi, AuthMode::Chatgpt) => Who::Plan,
        (Api::OpenAi, AuthMode::ApiKey) => Who::Api,
    }
}

/// Who hears the user: whoever is chosen, if there is a key for them. If nobody is chosen, whoever can, before all the one of the same maker as
/// the model.
fn ear(cfg: &Config, has: Has) -> Option<Who> {
    let wanted = cfg.ear.map(Who::of);
    let others: &[Who] = if cfg.ear_is_chosen() { &[] } else { &[Who::DeepSeek, Who::Api] };
    wanted.into_iter().chain(others.iter().copied()).find(|w| has.has(Side::Hear, *w))
}

fn fit_to(cfg: &mut Config, has: Has) {
    // a model of somebody else, entered by hand, may have an ear with a key of its own
    if Api::named(&cfg.provider.name).is_none() {
        return;
    }
    let (e, always) = (ear(cfg, has), cfg.always());
    cfg.heard_by(e.and_then(Who::ear), always);
}

/// Without a key for speech the program still works, with whatever is typed.
pub fn fit(cfg: &mut Config) {
    let has = Has::of(cfg);
    fit_to(cfg, has);
}

/// Whoever hears the user now goes on doing so, whatever becomes of the model.
fn stays(cfg: &Config, has: Has) -> Lines {
    ear(cfg, has).map_or(vec![], |w| hear_with(Some(w)))
}

/// Lines of the settings file: section, key and value as it is written there.
type Lines = Vec<(String, &'static str, String)>;

fn text(s: &str) -> String {
    Value::from(s).to_string()
}

fn use_it(who: Who) -> Lines {
    let mut l = vec![("model".into(), "provider", text(who.provider()))];
    if let Who::Plan | Who::Api = who {
        l.push(("provider.openai".into(), "auth", text(if who == Who::Plan { "chatgpt" } else { "api_key" })));
    }
    l
}

/// None: nobody, there is only typing.
fn hear_with(who: Option<Who>) -> Lines {
    vec![("hear".into(), "by", text(who.and_then(Who::ear).map_or("none", Ear::name)))]
}

fn entered(side: Side, url: &str, model: &str) -> Lines {
    vec![(side.section().into(), "url", text(url)), (side.section().into(), "model", text(model))]
}

/// Use this account from now on. `before`: which ones there were until now. If nobody has heard the user yet and this one can, it does that,
/// too: the same key is good for both.
fn begun(cfg: &Config, side: Side, who: Who, before: Has) -> Lines {
    match side {
        Side::Hear => hear_with(Some(who)),
        Side::Work if ear(cfg, before).is_none() && matches!(who, Who::DeepSeek | Who::Api) => [use_it(who), hear_with(Some(who))].concat(),
        Side::Work => [use_it(who), stays(cfg, before)].concat(),
    }
}

/// This account is gone. Nobody is left in place who has nothing to do it with. `before`, `now`: which ones there were and are.
fn ended(cfg: &Config, side: Side, who: Who, before: Has, now: Has) -> Lines {
    let mut l = if who == Who::Custom { entered(side, "", "") } else { vec![] };
    // the two services of the user's own have nothing to do with each other; a key is one and the same for both sides
    let gone = |s: Side| who != Who::Custom || s == side;
    if needs(&cfg.provider) == who && gone(Side::Work) {
        l.extend(use_it(now.instead(Side::Work, who).unwrap_or(if who == Who::Custom { Who::Api } else { who })));
    }
    l.extend(match ear(cfg, before) {
        Some(h) if h == who && gone(Side::Hear) => hear_with(now.instead(Side::Hear, who)),
        _ => stays(cfg, now),
    });
    l
}

/// What was pressed, as lines of the settings. None: there is no such thing.
fn chosen(id: &str, value: &str, cfg: &Config) -> Option<Lines> {
    let line = |section: &str, key: &'static str, value: &str| vec![(section.to_string(), key, text(value))];
    Some(match (id, value) {
        ("work", _) => use_it(Who::named(value)?),
        ("hear", _) => hear_with(Some(Who::named(value).filter(|w| w.ear().is_some())?)),
        // only OpenAI has two speeds
        ("speed", "fast" | "normal") => line(&format!("provider.{}", gpt(cfg)), "tier", if value == "fast" { FAST } else { STANDARD }),
        ("pointer", "fast" | "slow") => line("mouse", "speed", value),
        ("lang", "zh" | "en") => line("app", "language", value),
        ("mic", _) => line("audio", "microphone", value),
        ("mode", "key" | "open") => vec![("hear".into(), "always", (value == "open").to_string())],
        ("key", _) if keys::to_hold(value).is_some() => line("hotkeys", "talk", value),
        _ => return None,
    })
}

/// The provider that is meant by "GPT": one the user has named counts while it is in use.
fn gpt(cfg: &Config) -> &str {
    if cfg.provider.api == Api::OpenAi && cfg.provider.name != CUSTOM { &cfg.provider.name } else { OPENAI }
}

pub struct Accounts(pub Home);

impl Accounts {
    /// The settings as they are. If they cannot be read, the window still opens: it is where they can be reset.
    fn config(&self) -> Config {
        Config::load(&self.0.settings(), None, None).unwrap_or_else(|_| Config::delivered()).beside(&self.0.0)
    }

    /// The account in use is there.
    pub fn ready(&self) -> bool {
        let cfg = self.config();
        let named = Api::named(&cfg.provider.name).is_none();
        if named && cfg.provider.auth == AuthMode::ApiKey { cfg.key(&cfg.provider.key_env).is_ok() } else { Has::of(&cfg).has(Side::Work, needs(&cfg.provider)) }
    }

    pub fn apply_proxy(&self) {
        if let Ok(cfg) = Config::load(&self.0.settings(), None, None) {
            crate::proxy::set(cfg.proxy);
        }
    }

    pub fn lang(&self) -> Lang {
        self.config().lang()
    }

    /// As it stands in the settings.
    pub fn microphone(&self) -> String {
        self.config().audio.microphone
    }

    /// Whose model is at work.
    pub fn api(&self) -> Api {
        self.config().provider.api
    }

    /// The page on which the user can do something about it.
    pub fn page_about(&self, x: Trouble) -> &'static str {
        let p = self.config().provider;
        match x {
            // it is not a key that does the work, or not this one
            Trouble::Key(a) | Trouble::Region(a) if needs(&p) == Who::Plan || p.api != a => Side::Hear.name(),
            Trouble::Unfit if p.api != Api::Custom => Side::Hear.name(),
            Trouble::Silent | Trouble::NoMic => "speak",
            _ => Side::Work.name(),
        }
    }

    /// Everything the page shows. `mics`: the microphones there are.
    pub fn state(&self, mics: &[String]) -> Value {
        let cfg = self.config();
        let has = Has::of(&cfg);
        let gives = |id: &str, name: &str, value: &str, options: [[&str; 2]; 2]| json!({"id": id, "name": name, "value": value, "options": options});
        let mic = &cfg.audio.microphone;
        // the settings may name only a part of it
        let mic = mics.iter().find(|m| !mic.is_empty() && m.to_lowercase().contains(&mic.to_lowercase())).unwrap_or(mic);
        let tier = cfg.named(gpt(&cfg)).map(|p| p.tier).unwrap_or_default();
        let rows = [
            gives("speed", "speed", if [FAST, "priority"].contains(&tier.as_str()) { "fast" } else { "normal" }, [["normal", "normal"], ["fast", "quick"]]),
            gives("pointer", "pointer", if cfg.mouse.speed == Speed::Slow { "slow" } else { "fast" }, [["slow", "slow"], ["fast", "fast"]]),
        ];
        let key = |name: &str| cfg.named(name).ok().and_then(|p| cfg.key(&p.key_env).ok()).map(|k| json!({"tail": k.tail()}));
        let own = |side: Side| Own::of(&cfg, side).map(|o| json!({"model": o.model, "host": o.host(), "url": o.url, "key": cfg.key(&o.key_env).is_ok()}));
        let hand = needs(&cfg.provider);
        json!({
            "work": if has.has(Side::Work, hand) { hand.name() } else { "" },
            "hear": ear(&cfg, has).map_or("", Who::name),
            "acc": {"plan": chatgpt::mail().map(|m| json!({"mail": m})), "api": key(OPENAI), "deepseek": key(DEEPSEEK), "custom": own(Side::Work), "ear": own(Side::Hear)},
            "lang": cfg.lang().name(),
            "rows": rows,
            "talk": {"mode": if cfg.always() { "open" } else { "key" }, "key": cfg.hotkeys.talk, "name": keys::pretty(&cfg.hotkeys.talk), "mic": mic, "mics": mics},
            "prefs": {"lines": memory::lines(&self.preferences()).collect::<Vec<_>>(), "most": memory::MOST, "log": Self::memory().is_ok_and(|m| m.any())},
        })
    }

    /// What is known about the user. How long records are kept makes no difference here.
    fn memory() -> Result<Memory> {
        Memory::usual(0).context(NO_HOME)
    }

    /// The user's own preferences, one in each line.
    pub fn preferences(&self) -> String {
        Self::memory().map(|m| m.preferences()).unwrap_or_default()
    }

    /// Whoever is at work reads them again before the next step. Empty: there are none any more.
    pub fn set_preferences(&self, text: &str) -> Result<()> {
        Self::memory()?.set_preferences(text)
    }

    /// Delete what was done on the days before and today; whoever is at work forgets it, too.
    pub fn clear_history(&self) -> Result<()> {
        Self::memory()?.clear()
    }

    fn write(&self, lines: Lines) -> Result<()> {
        let path = self.0.settings();
        let mut all = read_text(&path)?;
        for (section, key, value) in lines {
            all = with_line(&all, &section, key, &value).map_err(anyhow::Error::msg)?;
        }
        write_text(&path, &all)
    }

    pub fn set(&self, id: &str, value: &str) -> Result<()> {
        let cfg = self.config();
        let mut l = chosen(id, value, &cfg).with_context(|| format!("{id} = {value}"))?;
        if id == Side::Work.name() {
            l.extend(stays(&cfg, Has::of(&cfg)));
        }
        self.write(l)
    }

    /// Everything as it was delivered, but whoever is connected stays, and so do who is used and the language.
    pub fn reset(&self) -> Result<()> {
        let cfg = self.config();
        self.0.restore()?;
        let mut l: Lines = [Side::Work, Side::Hear].into_iter().filter_map(|s| Own::of(&cfg, s).map(|o| entered(s, &o.url, &o.model))).flatten().collect();
        l.extend(use_it(needs(&cfg.provider)));
        l.extend(stays(&cfg, Has::of(&cfg)));
        l.push(("app".into(), "language", text(cfg.app.language.name())));
        self.write(l)
    }

    /// Try the key, keep it, and use it on this side. The error is for the page.
    pub async fn connect(&self, side: Side, who: Who, key: &str) -> Result<(), String> {
        let p = self.config().named(who.provider())?;
        let sane = Key::from(&p.key_env, key).map_err(|_| t(BAD_KEY.0, BAD_KEY.1))?;
        try_key(&p, &sane).await?;
        let keep = || -> Result<()> {
            let before = Has::of(&self.config());
            Safe::usual().context(NO_HOME)?.put(&p.key_env, key)?;
            self.write(begun(&self.config(), side, who, before))
        };
        keep().map_err(|e| format!("{e:#}"))
    }

    /// The user has signed in with ChatGPT.
    pub fn signed_in(&self) -> Result<()> {
        let cfg = self.config();
        self.write(begun(&cfg, Side::Work, Who::Plan, Has::of(&cfg)))
    }

    /// The key that goes to this address: the one just entered, otherwise the one that is there already, if it belongs there. None: there is
    /// none, and some services want none.
    pub fn key_for(&self, side: Side, url: &str, key: &str) -> Result<Option<Key>, String> {
        if !key.trim().is_empty() {
            return Key::from(CUSTOM, key).map(Some).map_err(|_| t(BAD_KEY.0, BAD_KEY.1).into());
        }
        let cfg = self.config();
        Ok(Own::of(&cfg, side).filter(|o| o.same_place(url)).and_then(|o| cfg.key(&o.key_env).ok()))
    }

    /// Use a service of the user's own that has been tried just now.
    pub fn enter(&self, side: Side, url: &str, key: &str, model: &str) -> Result<()> {
        let cfg = self.config();
        let (old, new) = (Own::of(&cfg, side), Own { url: url.trim().into(), model: model.trim().into(), key_env: String::new() });
        // whatever else is written there, the program could not start with it
        let ways: &[&str] = if side == Side::Hear { &["https://", "http://", "wss://"] } else { &["https://", "http://"] };
        anyhow::ensure!(ways.iter().any(|s| new.url.starts_with(s)) && !new.host().is_empty() && !new.model.is_empty(), "{}", t("地址或模型名称无效", "Invalid address or model name"));
        let name = match side {
            Side::Work => cfg.named(CUSTOM).map(|p| p.key_env),
            Side::Hear => cfg.transcriber_of(Ear::Custom).map(|x| x.key_env),
        }
        .map_err(anyhow::Error::msg)?;
        let (safe, before) = (Safe::usual().context(NO_HOME)?, Has::of(&cfg));
        // the key first: with an address and no key nothing would work
        if !key.trim().is_empty() {
            safe.put(&name, key)?;
        } else if !old.is_some_and(|o| o.same_place(&new.url)) {
            safe.cut(&name, &cfg.env_file)?;
        }
        self.write([entered(side, &new.url, &new.model), begun(&cfg, side, Who::Custom, before)].concat())
    }

    /// Forget this account. A key that both sides use is gone for both.
    pub async fn cut(&self, side: Side, who: Who) -> Result<()> {
        let cfg = self.config();
        let before = Has::of(&cfg);
        match who {
            Who::Plan => chatgpt::logout().await?,
            Who::Custom => {
                if let Some(o) = Own::of(&cfg, side) {
                    Safe::usual().context(NO_HOME)?.cut(&o.key_env, &cfg.env_file)?;
                }
            }
            _ => {
                let p = cfg.named(who.provider()).map_err(|e| anyhow!(e))?;
                Safe::usual().context(NO_HOME)?.cut(&p.key_env, &cfg.env_file)?;
            }
        }
        let mut now = Has::of(&cfg);
        if who == Who::Custom {
            *(if side == Side::Work { &mut now.hand } else { &mut now.ears[Ear::Custom as usize] }) = false;
        }
        self.write(ended(&cfg, side, who, before, now))
    }
}

const NO_HOME: &str = "USERPROFILE?";
const BAD_KEY: (&str, &str) = ("API Key 无效", "Invalid API key");
const NO_LINE: (&str, &str) = ("无法连接", "Can’t connect");

fn client() -> Result<reqwest::Client> {
    Ok(crate::proxy::client().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(15)).build()?)
}

/// Asks for the list of models, which costs nothing.
async fn try_key(p: &Provider, key: &Key) -> Result<(), String> {
    let r = async { client()?.get(p.at("models")).header("authorization", key.bearer()).send().await.map_err(anyhow::Error::from) }.await;
    let r = r.map_err(|_| t(NO_LINE.0, NO_LINE.1))?;
    let status = r.status();
    judged(status, &r.text().await.unwrap_or_default())
}

fn judged(status: StatusCode, answer: &str) -> Result<(), String> {
    match status {
        s if s.is_success() => Ok(()),
        StatusCode::UNAUTHORIZED => Err(t(BAD_KEY.0, BAD_KEY.1).into()),
        StatusCode::FORBIDDEN if answer.contains("country") => Err(t("当前地区不可用", "Not available in your region").into()),
        // a key that may do some things and not others, such as asking for this list
        StatusCode::FORBIDDEN => Ok(()),
        _ => Err(t(NO_LINE.0, NO_LINE.1).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Language;

    fn after(lines: Lines) -> Config {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("sayhand-accounts-{}-{n}", std::process::id()));
        let a = Accounts(Home(folder.clone()));
        a.0.prepare().unwrap();
        a.write(lines).unwrap();
        let cfg = Config::load(&a.0.settings(), None, None).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
        cfg
    }

    #[test]
    fn what_is_pressed_ends_up_in_the_settings() {
        let new = Config::delivered();
        let press = |all: &[(&str, &str)]| after(all.iter().flat_map(|(id, value)| chosen(id, value, &new).unwrap()).collect());
        let c = press(&[("work", "deepseek"), ("pointer", "slow"), ("lang", "en"), ("mic", "麦克风 (USB \"A\")"), ("key", "ctrl+alt")]);
        assert_eq!((c.provider.api, c.mouse.speed, c.app.language, c.lang()), (Api::DeepSeek, Speed::Slow, Language::En, Lang::En));
        assert_eq!((c.audio.microphone.as_str(), c.hotkeys.talk.as_str()), ("麦克风 (USB \"A\")", "ctrl+alt"));
        assert_eq!([press(&[]), press(&[("speed", "normal")]), press(&[("speed", "fast")])].map(|c| c.provider.tier), [FAST, STANDARD, FAST]);
        assert_eq!(needs(&press(&[("work", "plan")]).provider), Who::Plan);
        // who works and who hears are two things
        let c = press(&[("work", "plan"), ("hear", "deepseek")]);
        assert_eq!((needs(&c.provider), c.ear, c.always()), (Who::Plan, Some(Ear::DeepSeek), false));
        // how the user talks is the same with everybody
        for who in ["plan", "api", "deepseek"] {
            assert!(!press(&[("work", who)]).always() && press(&[("mode", "open"), ("work", who)]).always() && !press(&[("mode", "open"), ("mode", "key")]).always(), "{who}");
        }
        for (id, value) in [("hear", "plan"), ("work", "x"), ("speed", "\"\nkey = 1"), ("log.dir", "x"), ("lang", "fr"), ("key", "a"), ("key", "ctrl"), ("mode", "")] {
            assert!(chosen(id, value, &new).is_none(), "{id} {value}");
        }
    }

    #[test]
    fn the_page_gets_everything_it_shows() {
        let folder = std::env::temp_dir().join(format!("sayhand-page-{}", std::process::id()));
        let a = Accounts(Home(folder.clone()));
        a.0.prepare().unwrap();
        let mics = ["麦克风阵列 (Realtek)", "耳机"].map(String::from);
        let s = a.state(&mics);
        assert_eq!((&s["rows"][0]["id"], &s["rows"][1]["id"], &s["talk"]["mode"], &s["talk"]["name"]), (&json!("speed"), &json!("pointer"), &json!("key"), &json!("F8")));
        assert_eq!((&s["acc"]["custom"], &s["acc"]["ear"]), (&json!(null), &json!(null)));
        a.set("mic", "realtek").unwrap();
        a.set("mode", "open").unwrap();
        // a service of one's own shows where it is, and whether there is a key for it, but not the key
        let own = |url: &str| [entered(Side::Work, url, "m"), vec![("provider.custom".into(), "key_env", text("SAYHAND_NO_SUCH_KEY"))], use_it(Who::Custom)].concat();
        a.write(own("https://api.example.com:8443/v1")).unwrap();
        let s = a.state(&mics);
        assert_eq!((&s["work"], &s["talk"]["mode"], &s["talk"]["mic"]), (&json!("custom"), &json!("open"), &json!(mics[0])));
        assert_eq!(s["acc"]["custom"], json!({"model": "m", "host": "api.example.com:8443", "url": "https://api.example.com:8443/v1", "key": false}));
        assert!(a.ready(), "whether it wants a key is its own business");
        // as it was delivered, but for who is used and the language
        a.set("lang", "en").unwrap();
        a.set("pointer", "slow").unwrap();
        a.reset().unwrap();
        let s = a.state(&mics);
        assert_eq!((&s["work"], &s["acc"]["custom"]["model"], &s["lang"], &s["talk"]["mode"], &s["talk"]["mic"], &s["rows"][1]["value"]), (&json!("custom"), &json!("m"), &json!("en"), &json!("key"), &json!(""), &json!("fast")));
        assert!(a.set("nothing", "x").is_err());
        // an address that cannot be one never gets into the file
        for (side, url, model) in [(Side::Hear, "", "m"), (Side::Hear, "example.com/v1", "m"), (Side::Hear, "https://", "m"), (Side::Hear, "https://a.example", " "), (Side::Work, "wss://a.example", "m")] {
            assert!(a.enter(side, url, "", model).is_err(), "{url}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// `at`: OpenAI's key, DeepSeek's, and a service that hears.
    fn keys(plan: bool, at: [bool; 3], hand: bool) -> Has {
        Has { deepseek: at[1], plan, api: at[0], hand, ears: at }
    }

    #[test]
    fn whoever_there_is_a_key_for_hears() {
        let heard = |lines: Lines, has: Has| {
            let mut c = after(lines);
            fit_to(&mut c, has);
            (c.ear, c.provider.live.is_empty())
        };
        let plan = || [use_it(Who::Plan), chosen("mode", "open", &Config::delivered()).unwrap()].concat();
        // nobody is chosen
        assert_eq!(heard(plan(), keys(true, [true, true, false], false)), (Some(Ear::OpenAi), false));
        assert_eq!(heard(plan(), keys(true, [false, true, false], false)), (Some(Ear::DeepSeek), false));
        assert_eq!(heard(plan(), keys(true, [false; 3], false)), (None, true), "there is only typing");
        assert_eq!(heard(use_it(Who::DeepSeek), keys(false, [true, true, false], false)).0, Some(Ear::DeepSeek));
        // whoever is chosen, and nobody else in their place
        let chosen = || [plan(), hear_with(Some(Who::DeepSeek))].concat();
        assert_eq!(heard(chosen(), keys(true, [true, true, false], false)).0, Some(Ear::DeepSeek));
        assert_eq!(heard(chosen(), keys(true, [true, false, false], false)).0, None);
        assert_eq!(heard([plan(), hear_with(None)].concat(), keys(true, [true; 3], true)).0, None);
    }

    #[test]
    fn one_account_begins_and_another_takes_over() {
        // who works and who hears, one after the other
        let now = |start: &[Lines], then: &dyn Fn(&Config) -> Lines| {
            let c = after(start.concat());
            let c = after([start.concat(), then(&c)].concat());
            (needs(&c.provider), c.ear.filter(|_| c.ear_is_chosen()))
        };
        let (none, plan, deepseek, both) = (Has::default(), keys(true, [false; 3], false), keys(false, [false, true, false], false), keys(true, [false, true, false], false));
        // a plan does not hear, and a key does both if nobody hears yet
        assert_eq!(now(&[], &|c| begun(c, Side::Work, Who::Plan, none)), (Who::Plan, None));
        assert_eq!(now(&[use_it(Who::Plan)], &|c| begun(c, Side::Hear, Who::DeepSeek, plan)), (Who::Plan, Some(Ear::DeepSeek)));
        assert_eq!(now(&[], &|c| begun(c, Side::Work, Who::DeepSeek, none)), (Who::DeepSeek, Some(Ear::DeepSeek)));
        assert_eq!(now(&[use_it(Who::DeepSeek)], &|c| begun(c, Side::Work, Who::Plan, deepseek)), (Who::Plan, Some(Ear::DeepSeek)), "the ear stays");
        // and now they go
        let used = [use_it(Who::Plan), hear_with(Some(Who::DeepSeek))];
        assert_eq!(now(&used, &|c| ended(c, Side::Work, Who::Plan, both, deepseek)), (Who::DeepSeek, Some(Ear::DeepSeek)));
        let c = after([use_it(Who::Plan), hear_with(Some(Who::DeepSeek))].concat());
        assert!(ended(&c, Side::Hear, Who::DeepSeek, both, plan).contains(&("hear".into(), "by", text("none"))), "only typing");
        assert_eq!(now(&used, &|c| ended(c, Side::Hear, Who::DeepSeek, both, keys(true, [true, false, false], false))), (Who::Plan, Some(Ear::OpenAi)));
        // two services of one's own: one goes, the other stays
        let own = [entered(Side::Work, "https://a.example/v1", "m"), entered(Side::Hear, "https://b.example/v1", "e"), use_it(Who::Custom), hear_with(Some(Who::Custom))];
        let all = keys(true, [false, false, true], true);
        assert_eq!(now(&own, &|c| ended(c, Side::Hear, Who::Custom, all, keys(true, [false; 3], true))).0, Who::Custom);
        assert_eq!(now(&own, &|c| ended(c, Side::Work, Who::Custom, all, keys(true, [false, false, true], false))), (Who::Plan, Some(Ear::Custom)));
        assert_eq!(now(&own, &|c| ended(c, Side::Work, Who::Custom, all, keys(false, [false, false, true], false))).0, Who::Api, "nobody is left: where one begins");
        assert_eq!(keys(false, [false, true, false], false).instead(Side::Work, Who::Api), Some(Who::DeepSeek));
    }

    /// Everybody who updates comes from a file like this one, in which every provider had an ear of its own.
    #[test]
    fn after_the_update_from_0_2_0_everybody_talks_as_before() {
        let old = include_str!("../testdata/settings-v0.2.0.toml").replace("\r\n", "\n");
        let folder = std::env::temp_dir().join(format!("sayhand-from-0.2.0-{}", std::process::id()));
        let after = |changed: &[(&str, &str, &str)], has: Has| {
            let _ = std::fs::remove_dir_all(&folder);
            let own = changed.iter().fold(old.clone(), |t, (section, key, value)| with_line(&t, section, key, &text(value)).unwrap());
            let a = Accounts(Home(folder.clone()));
            write_text(&folder.join("defaults/settings.toml"), &old).unwrap();
            write_text(&a.0.settings(), &own).unwrap();
            a.0.prepare().unwrap();
            let mut c = Config::load(&a.0.settings(), None, None).unwrap();
            fit_to(&mut c, has);
            (needs(&c.provider), c.ear, c.provider.live, c.audio.microphone)
        };
        let (gpt, open) = (("provider.openai", "live", "gpt-live-1.2"), ("provider.deepseek", "live", "deepseek"));
        let (plan, deepseek) = (("provider.openai", "auth", "chatgpt"), ("model", "provider", "deepseek"));
        let s = |x: &str| x.to_string();
        let (api, both, only) = (keys(false, [true, false, false], false), keys(true, [true, true, false], false), keys(true, [false, true, false], false));
        assert_eq!(after(&[], api), (Who::Api, Some(Ear::OpenAi), s(""), s("")));
        assert_eq!(after(&[gpt, ("audio", "microphone", "USB")], api), (Who::Api, Some(Ear::OpenAi), s("gpt-live-1.2"), s("USB")), "and the rest stays");
        assert_eq!(after(&[deepseek, open], only), (Who::DeepSeek, Some(Ear::DeepSeek), s("deepseek"), s("")));
        assert_eq!(after(&[deepseek, gpt], only), (Who::DeepSeek, Some(Ear::DeepSeek), s(""), s("")), "what GPT is set to does not matter then");
        // with a plan somebody else hears: whoever there was a key for
        assert_eq!(after(&[plan, gpt], both), (Who::Plan, Some(Ear::OpenAi), s("gpt-live-1.2"), s("")));
        assert_eq!(after(&[plan, ("provider.openai", "transcribe", "deepseek")], both), (Who::Plan, Some(Ear::DeepSeek), s(""), s("")));
        assert_eq!(after(&[plan], only), (Who::Plan, Some(Ear::DeepSeek), s(""), s("")));
        assert_eq!(after(&[plan], keys(true, [false; 3], false)), (Who::Plan, None, s(""), s("")));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_key_goes_nowhere_else() {
        let own = Own { url: "https://a.example/v1".into(), model: "m".into(), key_env: String::new() };
        assert!(own.same_place("https://A.example/v2/ ") && own.same_place("https://a.example:443"));
        for other in ["https://b.example/v1", "http://a.example/v1", "https://a.example:8443/v1", "https://a.example.b.example", "a.example", ""] {
            assert!(!own.same_place(other), "{other}");
        }
    }

    #[test]
    fn trouble_leads_to_the_page_that_is_about_it() {
        let folder = std::env::temp_dir().join(format!("sayhand-trouble-{}", std::process::id()));
        let a = Accounts(Home(folder.clone()));
        a.0.prepare().unwrap();
        let page = |x| a.page_about(x);
        a.write([use_it(Who::Plan), hear_with(Some(Who::DeepSeek))].concat()).unwrap();
        assert_eq!((page(Trouble::Login), page(Trouble::Key(Api::DeepSeek)), page(Trouble::Key(Api::OpenAi)), page(Trouble::NoMic)), ("work", "hear", "hear", "speak"));
        a.write(use_it(Who::DeepSeek)).unwrap();
        assert_eq!((page(Trouble::Key(Api::DeepSeek)), page(Trouble::Key(Api::OpenAi))), ("work", "hear"));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn answers_are_understood() {
        assert!(judged(StatusCode::OK, "").is_ok() && judged(StatusCode::FORBIDDEN, "missing scopes").is_ok());
        assert_eq!(judged(StatusCode::UNAUTHORIZED, "").unwrap_err(), "API Key 无效");
        assert_eq!(judged(StatusCode::FORBIDDEN, "unsupported_country_region_territory").unwrap_err(), "当前地区不可用");
        assert_eq!(judged(StatusCode::BAD_GATEWAY, "").unwrap_err(), "无法连接");
    }
}
