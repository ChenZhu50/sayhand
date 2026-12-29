//! Finds out how to work with a service of which the user has only entered an address, a key and the name of a model: in which language it is
//! spoken to, what it does not take, whether the model sees pictures and calls functions, in which numbers it says where to press, how it is
//! kept from thinking long, and whether a line to it can be left open.
//!
//! All of that is seen from a few real questions with a picture made for it, like those it will get later. Nothing of the user's screen is in
//! them. What came of it is kept beside the address, so this is done once and again only when the address or the model changes.
use crate::auth::Auth;
use crate::key::Safe;
use crate::ui::t;
use crate::wire::{self, Answering, BadAddress, Depth, Extra, Format, Manner};
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::Cell;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

/// One question. Some think for long before the first word, and they are not told yet not to.
const PATIENCE: Duration = Duration::from_secs(90);
const LIST: Duration = Duration::from_secs(10);
const LINE: Duration = Duration::from_secs(20);
/// Whatever happens, it is not asked more often than this.
const MOST: u32 = 24;

/// The size of the picture, about the one it will get to see later.
const SIZE: (u32, u32) = (1067, 600);
/// Half the side of a block.
const HALF: i32 = 26;
/// The blocks on it: what color they have, how it looks in blue, green and red, and where the middle is. Somebody who cannot see them would
/// guess at red, green and blue. In pixels and in thousandths the places lie far apart.
const BLOCKS: [(&str, [u8; 3], (i32, i32)); 3] = [("yellow", [0, 205, 250], (212, 118)), ("purple", [190, 40, 140], (871, 243)), ("black", [20, 20, 20], (498, 507))];
const COLORS: [&str; 7] = ["red", "green", "blue", "yellow", "purple", "orange", "black"];

/// The numbers in which a model says where something is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Places {
    #[default]
    Pixels,
    /// From 0 to 1000 in both directions, whatever the size: 千问, Gemini.
    Thousandths,
}

impl Places {
    /// Where that is on a picture of this size, in pixels.
    pub fn pixel(self, (x, y): (f64, f64), (w, h): (u32, u32)) -> (f64, f64) {
        match self {
            Self::Pixels => (x, y),
            Self::Thousandths => (x * w as f64 / 1000.0, y * h as f64 / 1000.0),
        }
    }
}

/// How to work with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Found {
    /// Where questions go.
    pub address: String,
    pub manner: Manner,
    pub places: Places,
    /// It has hit all of the blocks.
    pub aims: bool,
    /// It thinks before it answers, whatever it is told.
    pub thinks: bool,
    /// A line can be left open, on which it remembers what was said.
    pub line: bool,
    /// How long the last answer took.
    pub ms: u64,
}

impl Found {
    /// What came of it, for whoever has asked for it.
    pub fn text(&self) -> String {
        let s = seconds(self.ms);
        match self {
            Self { aims: false, .. } => t("能用，但点得不准", "It works, but often misses what it clicks").into(),
            Self { thinks: true, .. } => t(format!("能用，但每步都会先想，约 {s} 秒"), format!("It works, but thinks before every step, about {s} s")),
            _ => t(format!("可以用，每步约 {s} 秒"), format!("It works, about {s} s a step")),
        }
    }
}

/// With one place behind the point as long as that matters.
pub fn seconds(ms: u64) -> String {
    let s = ms as f64 / 1000.0;
    if s < 9.95 { format!("{s:.1}") } else { format!("{s:.0}") }
}

/// The file with everything that was found out, beside the keys. There is no key in it.
const FILE: &str = "found.json";

/// Keep what was found out about this model at this address. `kind`: what it is used for.
pub fn keep_in(dir: &Path, kind: &str, url: &str, model: &str, found: &impl Serialize) -> Result<()> {
    let path = dir.join(FILE);
    let mut all = everything(&path);
    all.insert(name(kind, url, model), serde_json::to_value(found)?);
    std::fs::create_dir_all(dir)?;
    // whoever reads it at this moment gets the old one or the new one, never half of it
    let part = path.with_extension("part");
    std::fs::write(&part, serde_json::to_string_pretty(&all)?)?;
    std::fs::rename(&part, &path).with_context(|| format!("无法写入 {}", path.display()))
}

/// None: nobody has tried it yet, or it was found out by a version that kept it in another way.
pub fn kept_in<T: serde::de::DeserializeOwned>(dir: &Path, kind: &str, url: &str, model: &str) -> Option<T> {
    serde_json::from_value(everything(&dir.join(FILE)).remove(&name(kind, url, model))?).ok()
}

fn everything(path: &Path) -> serde_json::Map<String, Value> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn name(kind: &str, url: &str, model: &str) -> String {
    format!("{kind} {} {}", url.trim().trim_end_matches('/'), model.trim())
}

const WORKS: &str = "model";

/// Keep how to work with the model the user has entered.
pub fn keep(found: &Found, url: &str, model: &str) -> Result<()> {
    keep_in(Safe::usual().context("找不到用户文件夹")?.folder(), WORKS, url, model, found)
}

pub fn kept(url: &str, model: &str) -> Option<Found> {
    kept_in(Safe::usual()?.folder(), WORKS, url, model)
}

/// Why it cannot be used.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    Address(BadAddress),
    Key,
    Money,
    Busy,
    /// There is no model of that name; these are called something like it.
    NoModel(Vec<String>),
    /// It does not see pictures.
    Blind,
    /// It answers, but never calls a function.
    NoHands,
    Unreachable,
    /// Something is there, but none of the languages is spoken.
    NotAnApi,
    /// It is there, but has written down something else than what was said.
    Deaf,
    /// In the words of the service.
    Other(String),
}

/// So much of what the service says fits on the two lines there are for it.
const SHOWN: usize = 40;

impl Refusal {
    pub fn text(&self) -> String {
        let s = String::from;
        match self {
            Self::Address(BadAddress::Unreadable) => s(t("地址无法识别", "The address can’t be read")),
            Self::Address(BadAddress::Open) => s(t("地址要以 https:// 开头，不然 key 和截图会被路上的人看到", "The address must start with https://, or others could read your key and screen")),
            Self::Address(BadAddress::Secret) => s(t("地址里不要带 key，把它填在 key 那一栏", "Don’t put the key in the address, enter it as the key")),
            Self::Key => s(t("key 不对，或者没有权限用这个模型", "The key is wrong, or it may not use this model")),
            Self::Money => s(t("账户余额不足", "The account balance is empty")),
            Self::Busy => s(t("服务正忙，或者请求太频繁，过一会儿再试", "The service is busy, try again later")),
            Self::NoModel(like) if like.is_empty() => s(t("没有这个模型，检查一下模型名", "There is no such model, check the name")),
            Self::NoModel(like) => format!("{}{}", t("没有这个模型。名字相近的有：", "There is no such model. Similar names: "), like.join(t("、", ", "))),
            Self::Blind => s(t("这个模型看不了图，不能用来操作电脑", "This model can’t see pictures, so it can’t work the computer")),
            Self::NoHands => s(t("能回答，但不会操作：它没有按要求调用工具", "It answers, but doesn’t call tools, so it can’t work the computer")),
            Self::Unreachable => s(t("连不上，检查一下地址，或者代理是不是开着", "Can’t connect, check the address or your proxy")),
            Self::NotAnApi => s(t("这个地址上没有找到能用的接口，检查一下地址", "No usable API was found at this address")),
            Self::Deaf => s(t("能连上，但没听出字来，检查一下模型名", "It answers, but didn’t understand the test recording, check the model")),
            Self::Other(e) => {
                let e = words(e);
                let cut: String = e.chars().take(SHOWN).collect();
                format!("{}{cut}{}", t("服务拒绝了请求：", "The service refused: "), if cut.len() < e.len() { "…" } else { "" })
            }
        }
    }

    /// Which of the things the user has entered it is about: "url", "key" or "model". Empty: none of them.
    pub fn field(&self) -> &'static str {
        match self {
            Self::Address(BadAddress::Secret | BadAddress::Open | BadAddress::Unreadable) | Self::Unreachable | Self::NotAnApi => "url",
            Self::Key => "key",
            Self::NoModel(_) | Self::Blind | Self::NoHands | Self::Deaf => "model",
            Self::Money | Self::Busy | Self::Other(_) => "",
        }
    }

    /// Of several addresses each with a reason of its own, the one with the highest number tells the most.
    pub fn weight(&self) -> u32 {
        match self {
            Self::NotAnApi => 0,
            Self::Unreachable => 1,
            Self::Other(_) => 2,
            Self::Busy => 3,
            Self::Key => 4,
            Self::NoHands | Self::Deaf => 5,
            Self::Blind => 6,
            Self::Money | Self::Address(_) => 7,
            Self::NoModel(_) => 8,
        }
    }

    /// Whatever other address is tried, it would be the same.
    fn settles(&self) -> bool {
        matches!(self, Self::Unreachable | Self::Money | Self::NoModel(_) | Self::Address(_))
    }
}

/// What an error says, without what is written around it.
fn words(e: &str) -> String {
    let v: Value = serde_json::from_str(e).unwrap_or_default();
    let inner = [&v["error"]["message"], &v["message"], &v["error"], &v["detail"]].into_iter().find_map(Value::as_str);
    inner.unwrap_or(e).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What is being done, for whoever waits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    /// Is there somebody?
    Reaching,
    /// It answers. Can it see, and call functions?
    Trying,
    /// It thinks for long before it answers. How is it kept from that?
    Calming,
    /// Can a conversation go on?
    GoingOn,
    /// Can a line be left open?
    Line,
}

/// What became of one question.
enum Fail {
    /// Nobody answered.
    Away,
    Status(u16, String),
    /// It answered with something else.
    Strange,
    /// The answer broke off, or was an error.
    Broken(String),
    /// Enough of it.
    TooOften,
}

/// An answer to the question with the blocks.
struct Seen {
    /// Color and place, in its own numbers.
    steps: Vec<(String, (f64, f64))>,
    /// Id of the call, if there was one.
    calls: Vec<String>,
    /// The answer as it has to go back.
    kept: Value,
    /// It has thought, and for so many tokens, if it says so.
    thought: Option<u64>,
    ms: u64,
}

impl Seen {
    /// So many of the blocks it has named by their colors.
    fn right(&self) -> usize {
        BLOCKS.iter().filter(|b| self.steps.iter().any(|s| s.0 == b.0)).count()
    }

    /// In which numbers it speaks, and whether every block is hit. None: there is nothing to go by.
    fn aim(&self) -> Option<(Places, bool)> {
        let off = |p: Places| -> Option<f64> {
            let far = BLOCKS.iter().filter_map(|b| {
                let s = self.steps.iter().find(|s| s.0 == b.0)?;
                let (x, y) = p.pixel(s.1, SIZE);
                Some((x - b.2.0 as f64).abs().max((y - b.2.1 as f64).abs()))
            });
            far.fold(None, |most, d| Some(most.map_or(d, |m: f64| m.max(d))))
        };
        let (p, t) = (off(Places::Pixels)?, off(Places::Thousandths)?);
        let (places, far) = if p <= t { (Places::Pixels, p) } else { (Places::Thousandths, t) };
        Some((places, far <= HALF as f64))
    }

    /// The model sees the picture and does what it is told.
    fn good(&self) -> bool {
        self.right() >= 2
    }
}

/// What goes along with a question.
#[derive(Clone, Copy, PartialEq)]
enum With {
    All,
    NoPicture,
    NoTools,
}

/// A desktop with a window, and three blocks in it.
fn picture() -> Result<Vec<u8>> {
    let (w, h) = SIZE;
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let block = BLOCKS.iter().find(|b| (x - b.2.0).abs() <= HALF && (y - b.2.1).abs() <= HALF);
            let window = (40..1027).contains(&x) && (30..570).contains(&y);
            let [b, g, r] = match block {
                Some(b) => b.1,
                None if window && y < 58 => [225, 220, 215],
                None if window => [250, 250, 250],
                None => [150, 120, 90],
            };
            px.extend([b, g, r, 255]);
        }
    }
    crate::frame::encode(&px, SIZE, 85)
}

/// The function, made like the one it will have to call later: a list of steps of several kinds.
fn tools() -> Value {
    let step = |kind: &str, what: &str, more: Value| {
        let mut p = json!({"do": {"type": "string", "enum": [kind]}});
        p.as_object_mut().expect("object").extend(more.as_object().cloned().unwrap_or_default());
        let all: Vec<_> = p.as_object().expect("object").keys().cloned().collect();
        json!({"type": "object", "description": what, "properties": p, "required": all, "additionalProperties": false})
    };
    let n = json!({"type": "integer"});
    let steps = [step("click", "点一下截图上的 (x, y)", json!({"color": {"type": "string", "enum": COLORS}, "x": n, "y": n})), step("wait", "等一等", json!({}))];
    json!([{"type": "function", "name": crate::action::ACT, "description": "用鼠标操作电脑，几步按顺序做。", "strict": true,
        "parameters": {"type": "object", "properties": {"steps": {"type": "array", "items": {"anyOf": steps}}}, "required": ["steps"], "additionalProperties": false}}])
}

const RULES: &str = "你坐在用户旁边，替他操作电脑。你会看到屏幕截图，坐标是截图上的像素，原点在左上角。要做的事只用函数来做，不要写字回答。";
const TASK: &str = "窗口里有三个色块。把每一个都点一下，点在正中间：调用一次 act，steps 里写三步 click，color 写它的颜色。";
const AGAIN: &str = "再来一遍，三个色块都点一下。";

/// The ways to keep a service from thinking, the likeliest first.
fn ways(format: Format, address: &str, model: &str) -> Vec<(Depth, &'static str)> {
    let mut all = match format {
        Format::Messages => vec![(Depth::Thinking, ""), (Depth::Effort, "low")],
        Format::Responses => vec![(Depth::Reasoning, "none"), (Depth::Thinking, ""), (Depth::Enable, ""), (Depth::Reasoning, "low")],
        Format::Chat => vec![(Depth::Effort, "none"), (Depth::Thinking, ""), (Depth::Enable, ""), (Depth::Reasoning, "none"), (Depth::Effort, "low")],
    };
    let (address, model) = (address.to_lowercase(), model.to_lowercase());
    let likely = match () {
        _ if address.contains("openrouter") => Depth::Reasoning,
        _ if address.contains("aliyuncs") || model.contains("qwen") => Depth::Enable,
        _ if ["deepseek", "kimi", "glm", "doubao", "seed", "minimax"].iter().any(|n| model.contains(n)) => Depth::Thinking,
        _ => return all,
    };
    all.sort_by_key(|w| w.0 != likely);
    all
}

/// Somebody who is asked.
struct Service<'a> {
    http: &'a reqwest::Client,
    /// None: it wants no key, such as one on this computer.
    auth: Option<&'a Auth>,
    model: &'a str,
    picture: String,
    asked: Cell<u32>,
}

/// How to work with the service at this address. `on` is told what is being done.
pub async fn probe(http: &reqwest::Client, written: &str, model: &str, auth: Option<&Auth>, on: impl Fn(Stage)) -> Result<Found, Refusal> {
    let addresses = wire::addresses(written).map_err(Refusal::Address)?;
    let jpeg = picture().map_err(|e| Refusal::Other(format!("{e:#}")))?;
    let picture = format!("data:image/jpeg;base64,{}", base64::Engine::encode(&base64::engine::general_purpose::STANDARD, jpeg));
    let s = Service { http, auth, model: model.trim(), picture, asked: Cell::new(0) };
    on(Stage::Reaching);
    let mut worst = Refusal::NotAnApi;
    for (format, address) in addresses {
        let r = match s.settle(format, &address, &on).await {
            Ok(mut f) => {
                if f.manner.format == Format::Responses {
                    on(Stage::Line);
                    f.line = s.line(&f).await;
                }
                return Ok(f);
            }
            Err(Refusal::NoModel(_)) => Refusal::NoModel(alike(model, &models(http, written, auth).await)),
            Err(r) => r,
        };
        if r.settles() {
            return Err(r);
        }
        if r.weight() > worst.weight() {
            worst = r;
        }
    }
    Err(worst)
}

/// The names of the models there, as far as the service tells them.
pub async fn models(http: &reqwest::Client, written: &str, auth: Option<&Auth>) -> Vec<String> {
    let header = header(auth).await;
    let Ok(lists) = wire::lists(written) else { return vec![] };
    let anthropic = written.to_lowercase().contains("anthropic");
    for address in lists {
        let ask = async {
            let manner = Manner::new(if anthropic { Format::Messages } else { Format::Chat });
            let r = manner.signed(http.get(&address), header.as_ref()).send().await.ok()?.error_for_status().ok()?;
            let v: Value = r.json().await.ok()?;
            let all = v["data"].as_array().or(v["models"].as_array()).or(v.as_array())?;
            Some(all.iter().filter_map(|m| m["id"].as_str().or(m["name"].as_str()).or(m.as_str())).map(String::from).collect::<Vec<_>>())
        };
        if let Ok(Some(all)) = tokio::time::timeout(LIST, ask).await
            && !all.is_empty()
        {
            return all;
        }
    }
    vec![]
}

async fn header(auth: Option<&Auth>) -> Option<HeaderValue> {
    auth?.header().await.ok()
}

/// Up to three names that are written much like this one.
pub fn alike(name: &str, all: &[String]) -> Vec<String> {
    let bare = |s: &str| s.rsplit('/').next().unwrap_or(s).to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<Vec<_>>();
    let mine = bare(name);
    // how many letters have to be changed
    let far = |a: &[char], b: &[char]| {
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in a.iter().enumerate() {
            let mut before = std::mem::replace(&mut row[0], i + 1);
            for (j, y) in b.iter().enumerate() {
                let here = (before + (x != y) as usize).min(row[j] + 1).min(row[j + 1] + 1);
                before = std::mem::replace(&mut row[j + 1], here);
            }
        }
        row[b.len()]
    };
    let mut near: Vec<(usize, &String)> = all.iter().map(|m| (far(&mine, &bare(m)), m)).filter(|(d, m)| *d <= mine.len().max(4) / 2 || bare(m).starts_with(&mine)).collect();
    near.sort_by_key(|(d, m)| (*d, m.len()));
    near.into_iter().take(3).map(|(_, m)| m.clone()).collect()
}

/// What an error says that is no matter of how the question is put.
pub fn meaning(status: u16, text: &str) -> Option<Refusal> {
    let low = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| low.contains(w));
    let no_model = has(&["model_not_found", "model not found", "no such model", "unknown model", "invalid model", "not a valid model", "模型不存在", "未找到模型"])
        || low.contains("model") && has(&["does not exist", "not exist", "not found", "no available channel"]) && !has(&["<html", "<!doctype"]);
    let no_money = has(&["insufficient_quota", "insufficient balance", "insufficient credits", "credit balance", "余额", "欠费", "arrearage"]);
    Some(match status {
        _ if no_money => Refusal::Money,
        402 => Refusal::Money,
        400 | 403 | 404 | 422 | 500 | 503 if no_model => Refusal::NoModel(vec![]),
        401 | 403 => Refusal::Key,
        404 | 405 | 410 | 501 => Refusal::NotAnApi,
        429 => Refusal::Busy,
        300..400 => Refusal::NotAnApi,
        _ => return None,
    })
}

fn too_often() -> Refusal {
    Refusal::Other(t("试了很多次都没有成功", "it didn’t work after many tries").into())
}

impl Service<'_> {
    fn body(&self, with: With) -> Value {
        let mut parts = vec![json!({"type": "input_text", "text": TASK})];
        if with != With::NoPicture {
            parts.push(self.screen());
        }
        // "none": it matters only once it is known how to say it
        let mut b = json!({"model": self.model, "stream": true, "reasoning": {"effort": "none"}, "instructions": RULES, "input": [{"role": "user", "content": parts}]});
        if with != With::NoTools {
            (b["tools"], b["tool_choice"]) = (tools(), json!("required"));
        }
        b
    }

    fn screen(&self) -> Value {
        json!({"type": "input_image", "image_url": self.picture, "detail": "original"})
    }

    fn redact(&self, s: &str) -> String {
        let s: String = s.chars().take(300).collect();
        self.auth.map_or(s.clone(), |a| a.redact(&s))
    }

    async fn ask(&self, address: &str, m: &Manner, body: &Value) -> Result<Seen, Fail> {
        self.asked.set(self.asked.get() + 1);
        if self.asked.get() > MOST {
            return Err(Fail::TooOften);
        }
        let (t0, header) = (Instant::now(), header(self.auth).await);
        let went = async {
            let r = m.post(self.http, address, header.as_ref(), body.to_string().into()).await.map_err(|e| if e.is_connect() { Fail::Away } else { Fail::Broken(self.redact(&format!("{e:#}"))) })?;
            let status = r.status();
            if !status.is_success() {
                return Err(Fail::Status(status.as_u16(), self.redact(&r.text().await.unwrap_or_default())));
            }
            let (mut answer, mut thought) = (Answering::new(r, m.format), None);
            loop {
                let e = match answer.next().await {
                    Ok(Some(e)) => e,
                    Ok(None) => return Err(Fail::Strange),
                    // something came, but nothing of ours
                    Err(e) if e.downcast_ref::<reqwest::Error>().is_none() => return Err(Fail::Strange),
                    Err(e) => return Err(Fail::Broken(self.redact(&format!("{e:#}")))),
                };
                match e["type"].as_str().unwrap_or("") {
                    "response.reasoning_text.delta" | "response.reasoning_summary_text.delta" => thought = thought.or(Some(0)),
                    "response.completed" => {
                        let r = &e["response"];
                        let tokens = r["usage"]["output_tokens_details"]["reasoning_tokens"].as_u64().filter(|n| *n > 0);
                        return Ok(self.seen(r, tokens.or(thought), t0));
                    }
                    "error" | "response.failed" | "response.incomplete" => {
                        let what = if e["response"].is_object() { &e["response"]["error"] } else { &e };
                        return Err(Fail::Broken(self.redact(what["message"].as_str().unwrap_or(&what.to_string()))));
                    }
                    _ => {}
                }
            }
        };
        tokio::time::timeout(PATIENCE, went).await.unwrap_or_else(|_| Err(Fail::Broken(t("回答超时", "The answer took too long").into())))
    }

    fn seen(&self, r: &Value, thought: Option<u64>, t0: Instant) -> Seen {
        let calls: Vec<&Value> = r["output"].as_array().into_iter().flatten().filter(|o| o["type"] == "function_call").collect();
        let n = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
        let mut steps = vec![];
        for c in &calls {
            let args: Value = c["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).unwrap_or_default();
            // some write the list down as a text inside of the arguments
            let list = args["steps"].as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or(args["steps"].clone());
            for s in list.as_array().into_iter().flatten() {
                if let (Some(color), Some(x), Some(y)) = (s["color"].as_str(), n(&s["x"]), n(&s["y"])) {
                    steps.push((color.to_lowercase(), (x, y)));
                }
            }
        }
        let calls = calls.iter().filter_map(|c| c["call_id"].as_str()).map(String::from).collect();
        Seen { steps, calls, kept: r["kept"].clone(), thought, ms: t0.elapsed().as_millis() as u64 }
    }

    /// Ask until it is known how. `body`: as the Responses API has it; what was said before is in `said`, in the words of the service.
    async fn insist(&self, address: &str, m: &mut Manner, with: With) -> Result<Seen, Refusal> {
        let (body, mut again) = (self.body(with), true);
        let mut calmer = ways(m.format, address, self.model).into_iter();
        loop {
            let (status, text) = match self.ask(address, m, &m.whole(&body)).await {
                Ok(s) => return Ok(s),
                Err(Fail::Away) => return Err(Refusal::Unreachable),
                Err(Fail::Strange) => return Err(Refusal::NotAnApi),
                Err(Fail::TooOften) => return Err(too_often()),
                // once can be chance
                Err(Fail::Broken(_)) if std::mem::take(&mut again) => continue,
                Err(Fail::Broken(e)) => return Err(meaning(200, &e).unwrap_or(Refusal::Other(e))),
                Err(Fail::Status(s, text)) => (s, text),
            };
            let low = text.to_lowercase();
            match meaning(status, &text) {
                Some(Refusal::Key) if m.format == Format::Messages && m.without.insert(Extra::OwnHeader) => {}
                Some(Refusal::Busy) if std::mem::take(&mut again) => tokio::time::sleep(Duration::from_secs(3)).await,
                Some(r) => return Err(r),
                None if status >= 500 => {
                    if !std::mem::take(&mut again) {
                        return Err(Refusal::Other(text));
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                // whoever thinks cannot be made to call a function: then rather no thinking
                None if low.contains("thinking") && low.contains("tool_choice") && let Some((depth, least)) = calmer.next() => (m.depth, m.least) = (depth, least.into()),
                None => match m.yielding(&text) {
                    Some(next) => *m = next,
                    None if with == With::All => return Err(self.diagnosed(address, m, text).await),
                    None => return Err(Refusal::Other(text)),
                },
            }
        }
    }

    /// It turns the question down in every form. What is it that it does not take?
    async fn diagnosed(&self, address: &str, m: &Manner, text: String) -> Refusal {
        for (with, what) in [(With::NoPicture, Refusal::Blind), (With::NoTools, Refusal::NoHands)] {
            if self.ask(address, m, &m.whole(&self.body(with))).await.is_ok() {
                return what;
            }
        }
        Refusal::Other(text)
    }

    /// How it is asked in this language.
    async fn settle(&self, format: Format, address: &str, on: &impl Fn(Stage)) -> Result<Found, Refusal> {
        let mut m = Manner::new(format);
        let mut seen = self.insist(address, &mut m, With::All).await?;
        on(Stage::Trying);
        if !seen.good() {
            // once can be chance
            let first = seen;
            seen = self.insist(address, &mut m, With::All).await?;
            if !seen.good() {
                let called = !(first.steps.is_empty() && seen.steps.is_empty());
                return Err(if called { Refusal::Blind } else { Refusal::NoHands });
            }
        }
        if seen.thought.is_some() {
            on(Stage::Calming);
            (m, seen) = self.calmed(address, m, seen).await;
        }
        on(Stage::GoingOn);
        let next = self.go_on(address, &mut m, &seen).await?;
        // the better one of two shows what it can do
        let aims = [&seen, &next].into_iter().filter_map(Seen::aim).max_by_key(|a| a.1);
        let (places, aims) = aims.unwrap_or_default();
        let thinks = next.thought.is_some();
        Ok(Found { address: address.into(), manner: m, places, aims, thinks, line: false, ms: next.ms })
    }

    /// The way in which it thinks the least and still does what it is told.
    async fn calmed(&self, address: &str, m: Manner, seen: Seen) -> (Manner, Seen) {
        let (tried, mut best) = (m.depth, (m, seen));
        for (depth, least) in ways(best.0.format, address, self.model) {
            // while it thinks, some cannot be made to call a function
            let mut next = Manner { depth, least: least.into(), ..best.0.clone() };
            if depth == tried && tried != Depth::Silent {
                continue;
            }
            next.without.remove(&Extra::Forced);
            let mut r = self.ask(address, &next, &next.whole(&self.body(With::All))).await;
            if matches!(r, Err(Fail::Status(400 | 422, _))) && best.0.without.contains(&Extra::Forced) {
                next.without.insert(Extra::Forced);
                r = self.ask(address, &next, &next.whole(&self.body(With::All))).await;
            }
            let Ok(s) = r else { continue };
            let less = |a: &Seen, b: &Seen| match (a.thought, b.thought) {
                (None, _) => true,
                (Some(_), None) => false,
                // it does not say how much: then by the time
                (Some(a_), Some(b_)) if a_ == 0 || b_ == 0 => a.ms * 3 < b.ms * 2,
                (Some(a_), Some(b_)) => a_ * 3 < b_ * 2,
            };
            if s.good() && less(&s, &best.1) {
                let over = s.thought.is_none();
                best = (next, s);
                if over {
                    break;
                }
            }
        }
        best
    }

    /// The same once more, as the second question of a conversation: with its first answer, and with what became of its calls.
    async fn go_on(&self, address: &str, m: &mut Manner, first: &Seen) -> Result<Seen, Refusal> {
        let body = self.body(With::All);
        let mut again = true;
        loop {
            let mut whole = m.whole(&body);
            let results = first.calls.iter().map(|id| json!({"type": "function_call_output", "call_id": id, "output": "done"}));
            let new: Value = results.chain([json!({"role": "user", "content": [{"type": "input_text", "text": AGAIN}, self.screen()]})]).collect();
            let all = whole[m.format.field()].as_array_mut().expect("a list of ours");
            all.extend(m.kept(&first.kept));
            all.extend(m.said(&new));
            match self.ask(address, m, &whole).await {
                Ok(s) if s.good() || !std::mem::take(&mut again) => return if s.good() { Ok(s) } else { Err(Refusal::NoHands) },
                Ok(_) => {}
                Err(Fail::Status(400 | 422, text)) => match m.yielding(&text) {
                    Some(next) => *m = next,
                    None => return Err(Refusal::Other(text)),
                },
                Err(Fail::Status(..) | Fail::Broken(_)) if std::mem::take(&mut again) => tokio::time::sleep(Duration::from_secs(1)).await,
                Err(Fail::Status(s, text)) => return Err(meaning(s, &text).unwrap_or(Refusal::Other(text))),
                Err(Fail::Broken(e)) => return Err(Refusal::Other(e)),
                Err(Fail::Away) => return Err(Refusal::Unreachable),
                Err(Fail::Strange) => return Err(Refusal::NotAnApi),
                Err(Fail::TooOften) => return Err(too_often()),
            }
        }
    }

    /// Two short questions over a line that stays open; the second one goes on from the first. Whatever goes wrong: then there is none.
    async fn line(&self, f: &Found) -> bool {
        let went = async {
            let mut req = f.address.replacen("http", "ws", 1).into_client_request().ok()?;
            if let Some(h) = header(self.auth).await {
                req.headers_mut().insert(AUTHORIZATION, h);
            }
            let (mut ws, _) = crate::proxy::connect(req).await.ok()?;
            let mut from = Value::Null;
            for what in ["Say: one", "Say: two"] {
                let input = json!([{"role": "user", "content": [{"type": "input_text", "text": what}]}]);
                let mut b = f.manner.whole(&json!({"model": self.model, "reasoning": {"effort": "none"}, "input": input}));
                b["type"] = json!("response.create");
                b.as_object_mut()?.remove("include");
                if !from.is_null() {
                    b["previous_response_id"] = from.clone();
                }
                ws.send(Message::text(b.to_string())).await.ok()?;
                from = loop {
                    let Message::Text(t) = ws.next().await?.ok()? else { continue };
                    let e: Value = serde_json::from_str(&t).ok()?;
                    match e["type"].as_str()? {
                        "response.completed" => break e["response"]["id"].clone(),
                        "error" | "response.failed" | "response.incomplete" => return None,
                        _ => {}
                    }
                };
                from.as_str()?;
            }
            let _ = ws.close(None).await;
            Some(())
        };
        tokio::time::timeout(LINE, went).await.is_ok_and(|r| r.is_some())
    }
}

#[cfg(test)]
#[path = "probe_tests.rs"]
mod tests;
