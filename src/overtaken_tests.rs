//! What becomes of a question that nobody waits for any more, and of the conversation it belongs to.
use super::*;

/// As with OpenAI: one question at a time, and none without a picture.
fn alone(name: &str) -> Rig {
    let mut r = rig(name);
    (r.a.cfg.model.max_parallel, r.a.cfg.model.quick) = (1, false);
    r
}

/// As with a ChatGPT plan: one lane without a name, of which only the last answer is remembered; and single requests beside it.
async fn on_one_lane(r: &mut Rig, answers: Vec<Vec<(&'static str, Value)>>, beside: Vec<Vec<(&'static str, Value)>>) -> (mpsc::UnboundedReceiver<Value>, mpsc::UnboundedReceiver<Value>) {
    let state = std::sync::Mutex::new((VecDeque::from(answers), None::<String>));
    let (url, on_line) = crate::conversation::tests::stand_in(move |q| {
        let mut s = state.lock().unwrap();
        assert!(q.get("stream_id").is_none() && !q["input"].to_string().contains("configuration_update"), "a plan refuses both");
        if let Some(p) = q["previous_response_id"].as_str() {
            assert_eq!(Some(p), s.1.as_deref(), "everything before the last answer is forgotten");
        }
        let events = stream(&s.0.pop_front()?, 60);
        s.1 = events[0].1["response"]["id"].as_str().map(String::from);
        Some(events)
    })
    .await;
    let (http, single) = pretend_openai(Arc::new(std::sync::Mutex::new(beside.into()))).await;
    let line = crate::conversation::Line::new(&url, Auth::Key(Key::fake("test")), r.a.log.clone()).on_one_lane(true);
    crate::conversation::tests::connected(&line).await;
    r.with_model(http, Some(line));
    (on_line, single)
}

/// The answer over the lane is given up, as when the user corrects themselves, and the question is asked anew.
fn corrected(r: &mut Rig) {
    r.a.drop_flights(|f| !f.quick);
    r.a.ask("speech");
}

fn click(x: i32) -> (&'static str, Value) {
    ("click", json!({"x": x, "y": 100}))
}

fn all_of(asked: &mut mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
    std::iter::from_fn(|| asked.try_recv().ok()).collect()
}

#[tokio::test]
async fn on_a_plan_everything_goes_over_the_one_line() {
    let mut r = alone("one-lane-waited");
    let (mut on_line, mut single) = on_one_lane(&mut r, vec![vec![click(100)], vec![("wait", json!({"for": "screen"}))], vec![click(200)], vec![("done", json!({}))]], vec![]).await;
    r.hear("点一下左边", 0.9, 0.9);
    r.until("the first step", |r| r.a.task.acts() == 1 && r.asked() == Some("next step")).await;
    let id = r.flight();
    r.hear("，再点右边", 0.9, 0.9);
    assert!(r.flight() == id && r.a.tails.is_empty() && r.a.dirty, "the answer that is on its way is waited for");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    let all = all_of(&mut on_line);
    assert!(all.len() == 4 && all[1..].iter().all(|q| q["previous_response_id"].is_string()) && single.try_recv().is_err(), "{}", r.written());
    assert!(texts(&all[2]).contains("再点右边"));
}

#[tokio::test]
async fn on_a_plan_what_takes_more_thinking_goes_beside_the_line() {
    let mut r = alone("one-lane-thinks");
    let (mut on_line, mut single) = on_one_lane(&mut r, vec![vec![click(100)], waits(), vec![("done", json!({}))]], vec![vec![click(300)]]).await;
    r.hear("点一下左边", 0.9, 0.9);
    r.until("the first step", |r| r.a.task.acts() == 1 && r.asked() == Some("next step")).await;
    r.a.drop_flights(|_| true);
    r.a.task.think = true;
    r.a.ask("new words");
    assert!(r.a.flights[&r.flight()].think);
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    let q = single.recv().await.unwrap();
    assert_eq!(q["reasoning"]["effort"], r.a.cfg.provider.think);
    // nothing was refused, so the line is still there and the conversation goes on over it
    let all = all_of(&mut on_line);
    assert!(all.len() == 3 && all.last().unwrap()["previous_response_id"].is_string() && r.a.line_failures == 0, "{}", r.written());
}

#[tokio::test]
async fn on_a_plan_the_conversation_goes_on_from_the_last_answer_whoever_wanted_it() {
    let mut r = alone("one-lane");
    let (mut on_line, mut single) = on_one_lane(&mut r, vec![vec![click(100)], vec![("task", json!({"name": "点来点去"})), click(200)], vec![("done", json!({}))]], vec![vec![click(300)]]).await;
    r.hear("点一下左边", 0.9, 0.9);
    r.until("the first step", |r| r.a.task.acts() == 1 && r.asked() == Some("next step")).await;
    r.hear("，再点右边", 0.9, 0.9);
    corrected(&mut r);
    assert!(r.a.tails.len() == 1 && r.a.flights.values().filter(|f| !f.quick).count() == 1, "the old answer is read to its end, and the new question does not wait for that");
    let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
    assert_eq!(did, ["click(300, 100)"], "nothing of the answer that was given up");
    // the one beside it was told everything, with a sharp picture
    let q = single.recv().await.unwrap();
    assert!(q["previous_response_id"].is_null() && texts(&q).contains("点一下左边，再点右边") && texts(&q).contains("1920x1080 pixels") && single.try_recv().is_err(), "{}", texts(&q));
    let all = all_of(&mut on_line);
    assert_eq!(all.len(), 3, "{}", r.written());
    let told = outputs(&all[2]);
    assert!(told.iter().all(|t| t.starts_with("not carried out")) && !told.is_empty(), "{told:?}");
    assert!(texts(&all[2]).contains("Besides your last answer: click(167, 56) -> done"), "{}", texts(&all[2]));
}

#[tokio::test]
async fn on_a_plan_an_answer_that_only_waits_is_gone_on_from_as_well() {
    let mut r = alone("one-lane-waits");
    let (mut on_line, mut single) = on_one_lane(&mut r, vec![waits(), vec![("done", json!({}))]], vec![]).await;
    r.hear("帮我看一下", 0.9, 0.9);
    // one question for all words, or the script would be used up too early
    r.a.task.silence_looks = SILENCE_LOOKS;
    r.until("its end", |r| r.a.flights.is_empty()).await;
    r.hear("左边那个", 0.9, 0.9);
    r.a.task.silence_looks = SILENCE_LOOKS;
    r.until("the end", |r| r.a.task.finished.is_some() && r.a.flights.is_empty()).await;
    let all = all_of(&mut on_line);
    assert!(all.len() == 2 && all[1]["previous_response_id"].is_string() && single.try_recv().is_err());
    // when the lane breaks under an answer nobody wants, everything is told again
    assert!(r.a.head.is_some());
    r.hear("再看右边", 0.9, 0.9);
    corrected(&mut r);
    r.until("the break", |r| r.a.tails.is_empty()).await;
    assert!(r.a.head.is_none() && r.a.line_failures == 1);
}

#[tokio::test]
async fn an_answer_that_breaks_off_leaves_no_picture_behind() {
    let mut r = alone("no-picture-left");
    r.hear("打开记事本", 0.9, 0.9);
    let id = r.flight();
    r.reply(id, Action::Task { name: Some("记事本".into()), lasting: false });
    // it came over the line, where it cannot be called off
    r.a.flights.get_mut(&id).unwrap().abort = None;
    r.a.drop_flights(|f| !f.quick);
    assert!(r.a.tails.contains_key(&id), "its end may still come, and what it was about is kept for that");
    r.a.on_model(id, (1920, 1080), ModelEv::Failed("连接已断开".into()));
    assert!(r.a.tails.is_empty());
    assert_eq!(r.a.line_failures, 0, "with more than one lane the others go on");
}

/// Something has been marked, and the look at whether it came out well is on its way.
fn being_checked(name: &str) -> (Rig, u64) {
    let mut r = alone(name);
    r.hear("哪个是保存", 0.9, 0.9);
    let id = r.flight();
    r.answers(id, vec![draw("u1", Pen::Line, &[(300, 320), (380, 320)]), label("t1", 600, 400, "点这里保存"), Action::Wait { on: WaitFor::User }]);
    assert_eq!(r.wait_for_question(), Some(REVIEW));
    let id = r.flight();
    (r, id)
}

#[tokio::test]
async fn a_look_at_our_own_marks_is_dropped_when_the_user_wants_something() {
    let (mut r, look) = being_checked("check-dropped");
    r.hear("点一下设置", 0.9, 0.9);
    let id = r.flight();
    assert!(id != look && r.a.flights.values().filter(|f| !f.quick).count() == 1 && r.asked() == Some("speech"));
    assert!(r.written().lines().any(|l| l.contains("\"given_up\"") && l.contains("\"check\"") && l.contains(REVIEW)), "{}", r.written());
    r.reply(id, Action::Click { x: 100, y: 100 });
    assert_eq!(r.presses().len(), 1);
}

#[tokio::test]
async fn a_look_that_is_about_to_begin_waits_for_the_question_about_the_words() {
    let (mut r, look) = being_checked("check-put-off");
    r.a.drop_flights(|_| true);
    r.a.look = Some((Instant::now() - Duration::from_secs(1), REVIEW));
    r.a.task.engaged = true;
    r.hear("点一下设置", 0.9, 0.1);
    r.a.on_tick();
    assert!(r.asked().is_none() && r.a.look.is_some());
    later_on(&mut r, 2100);
    r.a.on_tick();
    assert!(r.asked().is_some_and(|w| w != REVIEW) && r.a.look.is_none() && r.flight() != look, "{:?}", r.asked());
}

#[tokio::test]
async fn a_look_that_has_begun_to_put_something_right_is_not_taken_back() {
    let (mut r, look) = being_checked("check-begun");
    r.a.on_model(look, (1920, 1080), ModelEv::Growing { action: label("t1", 620, 420, "点") });
    r.hear("点一下设置", 0.9, 0.9);
    assert!(r.flight() == look && r.a.dirty);
    r.answers(look, vec![label("t1", 620, 420, "点这里保存")]);
    assert_eq!(r.asked(), Some("new words"), "and the words are not forgotten");
}

#[tokio::test]
async fn any_other_question_is_waited_for() {
    let mut r = alone("check-other");
    r.hear("打开记事本", 0.9, 0.9);
    let id = r.flight();
    r.hear("，写上明天开会", 0.9, 0.9);
    assert!(r.flight() == id && r.a.dirty && !r.written().contains("given_up"), "asking anew at every word starts later and hardly ends sooner");
}

#[tokio::test]
async fn wiping_and_the_next_step_fit_into_one_answer() {
    let marked = |name: &str| {
        let (mut r, look) = being_checked(name);
        r.answers(look, vec![Action::Done]);
        r.hear("好，帮我点一下", 0.9, 0.9);
        let id = r.flight();
        (r, id)
    };
    let (erase, click) = (|id: &str| Action::Erase { id: id.into(), only: false }, |x, y| Action::Click { x, y });
    let basis = |r: &Rig| r.jobs.try_iter().find_map(|j| if let Job::Do { action, basis, .. } = j { Some((action.describe(), basis.marks)) } else { None });
    let (mut r, id) = marked("wipe-along");
    r.reply(id, erase("t1"));
    r.reply(id, erase("u1"));
    r.reply(id, click(340, 300));
    let now = r.a.ink.watch.rev();
    assert_eq!(basis(&r), Some(("click(340, 300)".into(), now)), "the marks are as this answer has left them");
    assert!(r.marks().is_empty(), "{:?}", r.marks());
    assert_eq!(r.a.flights.keys().copied().collect::<Vec<_>>(), [id], "no question in between");
    // where the text lay the model has not seen anything yet
    let (mut r, id) = marked("wipe-under");
    let [x0, y0, x1, y1] = r.area("t1");
    r.answers(id, vec![erase("all"), click((x0 + x1) / 2, (y0 + y1) / 2)]);
    assert!(basis(&r).is_none() && r.asked() == Some("next step"));
    // nor does a later step of the same answer go there
    let (mut r, id) = marked("wipe-under-later");
    r.reply(id, erase("all"));
    r.reply(id, click(100, 100));
    r.reply(id, click((x0 + x1) / 2, (y0 + y1) / 2));
    assert!(r.presses().len() == 1 && r.a.acting.as_ref().unwrap().queue.is_empty() && r.a.acting.as_ref().unwrap().closed);
    // somebody else has changed the marks as well: that the model does not know
    let (mut r, id) = marked("wipe-closed");
    r.a.ink.run(Cmd::Erase { which: "t1".into() });
    r.reply(id, erase("u1"));
    r.reply(id, click(340, 300));
    assert_ne!(basis(&r).unwrap().1, r.a.ink.watch.rev());
    // wiped too late, it is left, and the steps after it are done all the same
    let (mut r, id) = marked("wipe-late");
    r.reply(id, click(340, 300));
    r.reply(id, erase("t1"));
    r.reply(id, click(100, 100));
    let a = r.a.acting.as_ref().unwrap();
    assert!(a.queue.len() == 1 && !a.closed && !r.marks().is_empty());
    // a new mark still has to be looked at first
    let (mut r, id) = marked("wipe-and-draw");
    r.answers(id, vec![erase("t1"), label("t2", 900, 400, "这里"), click(340, 300)]);
    assert!(basis(&r).is_none());
    // DeepSeek does one after the other
    let (mut r, id) = marked("wipe-deepseek");
    r.a.cfg.provider.api = crate::config::Api::DeepSeek;
    r.answers(id, vec![erase("t1"), click(340, 300)]);
    assert!(basis(&r).is_none() && r.asked() == Some("next step"));
}
