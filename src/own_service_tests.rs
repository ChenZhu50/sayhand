//! The model at work is one that the user has brought along: somebody else's service, played on this computer, from the first word to the
//! last step.
use super::*;
use crate::conversation::Line;
use crate::memory::Memory;
use crate::wire::tests::{Asked, Reply, service, stream as lines};
use crate::wire::{Format, Manner, Places, Service};
use std::sync::Mutex;

type Heard = Arc<Mutex<Vec<Asked>>>;

fn answer(delta: Value, why: &str) -> Reply {
    let usage = json!({"prompt_tokens": 1000, "completion_tokens": 20, "cost": 0.002});
    (200, "text/event-stream", lines(&[json!({"id": "a", "choices": [{"delta": delta}]}), json!({"choices": [{"delta": {}, "finish_reason": why}], "usage": usage})]))
}

fn says(text: &str) -> Reply {
    answer(json!({"content": text}), "stop")
}

/// It calls these functions.
fn calls(all: &[(&str, Value)]) -> Reply {
    let all: Vec<_> = all.iter().enumerate().map(|(i, (name, args))| json!({"index": i, "id": format!("{name}-{i}"), "type": "function", "function": {"name": name, "arguments": args.to_string()}})).collect();
    answer(json!({"tool_calls": all}), "tool_calls")
}

fn clicks(all: &[(i32, i32)]) -> Reply {
    calls(&[("act", json!({"steps": all.iter().map(|(x, y)| json!({"do": "click", "x": x, "y": y})).collect::<Vec<_>>()}))])
}

/// It gives these answers to what comes with a picture, one after the other, and this one to everything else.
async fn own(r: &mut Rig, places: Places, script: Vec<Reply>, aside: Reply) -> Heard {
    own_sized(r, (places, false), script, aside).await
}

/// The same; the second of them says whether large pictures arrive there as they are.
async fn own_sized(r: &mut Rig, places: (Places, bool), script: Vec<Reply>, aside: Reply) -> Heard {
    let script = Mutex::new(VecDeque::from(script));
    let (url, asked) = service(move |a| match a.body["tools"].is_array() {
        true => script.lock().unwrap().pop_front().unwrap_or_else(|| (500, "text/plain", "it was not to be asked so often".into())),
        false => aside.clone(),
    })
    .await;
    let file = r.dir.join("settings.toml");
    std::fs::write(&file, format!("[model]\nprovider = \"custom\"\nquick = false\n[provider.custom]\nurl = \"{url}/v1\"\nmodel = \"m\"\n")).unwrap();
    let cfg = Config::load(&file, None, None).unwrap();
    assert_eq!((cfg.provider.api, cfg.provider.small_height), (Api::Custom, 0));
    let found = Service::new(&format!("{url}/v1/chat/completions"), Manner::new(Format::Chat), places, false, 100);
    let (provider, auth, http) = (cfg.provider.clone(), Auth::Key(Key::fake("test")), crate::vision::client().unwrap());
    let line = Line::telling_all(provider.clone(), auth.clone(), r.a.log.clone(), http.clone()).at_service(Some(Arc::new(found)));
    let case = Case { small: false, parts: true, twice: false, whole: true, ..r.a.vision.case };
    r.a.vision = Arc::new(Vision { http, auth, provider, quality: 85, prompts: Arc::new(crate::prompts::Prompts::of(Api::Custom)), case, line: Some(line) });
    r.a.cfg = cfg;
    asked
}

fn questions(asked: &Heard) -> Vec<Value> {
    asked.lock().unwrap().iter().filter(|a| a.path == "/v1/chat/completions").map(|a| a.body.clone()).collect()
}

/// The words of the last message.
fn newest(q: &Value) -> String {
    let last = q["messages"].as_array().unwrap().last().unwrap();
    last["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n")
}

fn roles(q: &Value) -> Vec<&str> {
    q["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_that_counts_in_thousandths_presses_the_right_place() {
    let mut r = held("own-thousandths", None);
    let asked = own(&mut r, Places::Thousandths, vec![clicks(&[(500, 500), (1000, 0)]), calls(&[("done", json!({}))])], says("")).await;
    r.type_in("点一下中间，再点右上角");
    let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
    assert_eq!((did.len(), did[0].as_str()), (2, "click(960, 540)"), "{did:?}");
    let (x, y) = did[1].trim_start_matches("click(").trim_end_matches(')').split_once(", ").unwrap();
    assert!((1918..1920).contains(&x.parse::<i32>().unwrap()) && y == "0", "still on the screen: {did:?}");
    let q = questions(&asked);
    assert_eq!(q.len(), 2);
    assert!(newest(&q[0]).contains("Screen now, 1000x1000 pixels"), "{}", newest(&q[0]));
    assert!(q[0]["messages"].to_string().contains("data:image/jpeg;base64,"));
    // what it said before comes back the way it said it, with what became of it right behind
    assert_eq!((roles(&q[0]), roles(&q[1])), (vec!["system", "user"], vec!["system", "user", "assistant", "tool", "user"]));
    let m = &q[1]["messages"];
    assert_eq!((&m[2]["tool_calls"][0]["id"], &m[3]["tool_call_id"]), (&json!("act-0"), &json!("act-0")));
    assert!(m[3]["content"].as_str().unwrap().contains("done") && m[1] == q[0]["messages"][1], "and nothing before it has changed");
    assert!((r.a.ledger.spent().0 - 0.004).abs() < 1e-9, "it says itself what it costs");
}

/// The quicker of two answers is done, the other one is not, and the conversation goes on as if there had been only one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn at_the_fast_speed_each_question_goes_out_twice_and_is_done_once() {
    let mut r = held("own-fast", None);
    let (click, end) = (clicks(&[(500, 500)]), calls(&[("done", json!({}))]));
    let asked = own(&mut r, Places::Thousandths, vec![click.clone(), click, end.clone(), end], says("")).await;
    assert!(r.a.cfg.provider.one_by_one() && !r.a.cfg.provider.twice, "unless the user wants it otherwise");
    (r.a.cfg.provider.pace, r.a.cfg.provider.twice) = (crate::config::Pace::Fast, true);
    let both = async |n: usize| {
        for _ in 0..400 {
            if questions(&asked).len() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("{} instead of {n}", questions(&asked).len());
    };
    r.type_in("点一下中间");
    both(2).await;
    assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await, ["click(960, 540)"]);
    both(4).await;
    let q = questions(&asked);
    assert!(q.len() == 4 && q[0]["messages"] == q[1]["messages"] && q[2]["messages"] == q[3]["messages"]);
    assert_eq!(roles(&q[2]), ["system", "user", "assistant", "tool", "user"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_that_counts_in_pixels_gets_a_picture_that_nobody_makes_smaller() {
    for (large, (w, h)) in [(false, crate::crops::for_anybody(1920, 1080, 1.0)), (true, crate::crops::TRIED)] {
        let mut r = held(&format!("own-pixels-{large}"), None);
        let asked = own_sized(&mut r, (Places::Pixels, large), vec![clicks(&[(w as i32 / 2, h as i32 / 2)]), calls(&[("done", json!({}))])], says("")).await;
        r.type_in("点一下中间");
        let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
        let middle = crate::frame::to_native(w as i32 / 2, h as i32 / 2, (w, h), (1920, 1080));
        assert_eq!(did, [format!("click({}, {})", middle.0, middle.1)]);
        assert!((middle.0 - 960).abs() < 3 && (middle.1 - 540).abs() < 3, "{middle:?}");
        assert!(newest(&questions(&asked)[0]).contains(&format!("Screen now, {w}x{h} pixels")));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_only_writes_is_told_once_and_then_taken_at_its_word() {
    let mut r = held("own-writes", None);
    let script = vec![clicks(&[(500, 500)]), says("我已经点了中间。"), says("中间已经点好了。"), says("现在是三点。"), says("我来点。"), calls(&[("done", json!({}))])];
    let asked = own(&mut r, Places::Thousandths, script, says("")).await;
    r.type_in("点一下中间");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    let q = questions(&asked);
    assert_eq!(q.len(), 3, "{}", r.written());
    assert!(!newest(&q[1]).contains("只写了文字") && newest(&q[2]).contains("只写了文字"), "{}", newest(&q[2]));
    assert_eq!(r.a.task.steps.last().unwrap().words.as_deref(), Some("中间已经点好了。"), "the user gets to read it");
    // from then on a plain answer is one
    r.type_in("现在几点");
    r.until("the answer", |r| r.a.task.steps.iter().any(|s| s.words.as_deref() == Some("现在是三点。"))).await;
    assert!(questions(&asked).len() == 4 && r.a.task.finished.is_some(), "{}", r.written());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_it_does_not_take_any_more_is_left_out_from_then_on() {
    let mut r = held("own-changed", None);
    let refusal = (400, "application/json", json!({"error": {"message": "tool_choice 'required' is not supported"}}).to_string());
    let asked = own(&mut r, Places::Thousandths, vec![refusal, clicks(&[(500, 500)]), calls(&[("done", json!({}))])], says("")).await;
    r.type_in("点一下中间");
    assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await.len(), 1);
    let forced: Vec<bool> = questions(&asked).iter().map(|q| q["tool_choice"] == "required").collect();
    assert_eq!(forced, [true, false, false], "the user has noticed nothing: {}", r.written());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_that_takes_a_plan_is_thought_about_first() {
    let mut r = held("own-hard", None);
    let done = || calls(&[("done", json!({}))]);
    let asked = own(&mut r, Places::Thousandths, vec![done(), done(), done()], says("是")).await;
    r.type_in("查一下明天去上海的高铁，挑最便宜的那班");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    let q = questions(&asked);
    let small = q.iter().find(|q| q["tools"].is_null()).expect("a small question of its own");
    assert!(small.to_string().contains("他说：查一下明天去上海的高铁") && !small.to_string().contains("image"), "{small}");
    assert!(r.written().contains("\"hard\":true") && r.written().contains("\"think\":true"), "{}", r.written());
    // the plain question that was given up for it may arrive after it
    assert!(q.iter().any(|q| q["tools"].is_array() && newest(q).contains("先把整条路想一遍")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_came_of_it_is_written_down_once_it_is_over() {
    let mut r = held("own-note", None);
    let m = Memory::at(&r.dir.join("kept"), 7);
    r.a.kept = Kept::new(Some(m.clone()));
    let places: Vec<(i32, i32)> = (1..=5).map(|n| (n * 100, 300)).collect();
    let asked = own(&mut r, Places::Thousandths, vec![clicks(&places), calls(&[("done", json!({}))]), calls(&[("change", json!({"remove": [], "add": []}))])], says("<think>嗯</think>三家报价填进了 报价.xlsx。")).await;
    r.type_in("把三家的报价填进表里");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    r.a.end_task("完成");
    r.until("the note", |r| !r.a.kept.pending()).await;
    let q = questions(&asked);
    // two for the work, one about the user's words and one about what was done, in whichever order
    let of = |what: &str| q.iter().filter(|q| q.to_string().contains(what)).collect::<Vec<_>>();
    let ([last], [words]) = (&of("助手做的，按先后")[..], &of("用户刚才说的：")[..]) else { panic!("{q:?}") };
    assert_eq!((q.len(), last["tools"].is_null()), (4, true), "a question of its own, without the conversation");
    assert!(!words.to_string().contains("image") && !words.to_string().contains("click"), "{words}");
    assert!(last.to_string().contains("用户说的：把三家的报价填进表里") && !last.to_string().contains("image"), "{last}");
    let today = chrono::Local::now().date_naive();
    assert!(m.told(today, today, today).contains("三家报价填进了 报价.xlsx"), "{}\n{}", m.told(today, today, today), r.written());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_is_not_waited_for_as_long_as_on_the_bad_day_it_was_tried() {
    let mut r = held("own-pace", None);
    own(&mut r, Places::Thousandths, vec![calls(&[("done", json!({}))])], says("")).await;
    let slow = Service::new(&r.a.vision.line.as_ref().unwrap().service().unwrap().address, Manner::new(Format::Chat), (Places::Thousandths, false), false, 12_511);
    let v = Arc::make_mut(&mut r.a.vision);
    v.line = v.line.take().map(|l| l.at_service(Some(Arc::new(slow))));
    let usual = Duration::from_millis(2500);
    assert_eq!(r.a.vision.silence(usual), Duration::from_millis(50_044));
    r.type_in("点一下中间");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    assert!(r.a.vision.silence(usual) < Duration::from_secs(10), "one answer has shown that it is quicker");
}
