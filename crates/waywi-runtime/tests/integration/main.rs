//! Consolidated headless integration tests for `waywi-runtime`.

use std::time::Duration;

use waywi_runtime::subscription::Subscriptions;
use waywi_runtime::timer::Timer;
use waywi_runtime::{App, Application, Capabilities, EffectCtx, HeadlessRuntime, Surfaces};
use waywi_ui::surface::WindowSurface;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Msg {
    Tick,
    Conditional,
    Opt(u32),
}

struct TestApp;

impl Application for TestApp {
    type State = u32;
    type Message = Msg;

    fn init(_ctx: &mut EffectCtx<'_, Self::Message>) -> waywi_core::Result<Self::State> {
        Ok(0)
    }

    fn update(
        state: &mut Self::State,
        msg: Self::Message,
        _ctx: &mut EffectCtx<'_, Self::Message>,
    ) -> waywi_core::Result<()> {
        match msg {
            Msg::Tick => *state += 1,
            Msg::Conditional => *state += 10,
            Msg::Opt(v) => *state += v,
        }
        Ok(())
    }

    fn view(_state: &Self::State) -> Surfaces<Self::Message> {
        Surfaces::new().surface(WindowSurface::new("main"))
    }

    fn subscriptions(state: &Self::State) -> Subscriptions<Self::Message> {
        Subscriptions::new()
            .with(Timer::every("tick", Duration::from_secs(1), Msg::Tick))
            .when(*state > 0, |s| {
                s.with(Timer::every(
                    "cond",
                    Duration::from_secs(2),
                    Msg::Conditional,
                ))
            })
            .when_some((*state > 1).then_some(5u32), |s, v| {
                s.with(Timer::every("opt", Duration::from_secs(3), Msg::Opt(v)))
            })
            .maybe(None)
            .apply(|s| s)
    }
}

#[test]
fn headless_runtime_and_declarative_subscriptions_work() {
    let _app = App::new().name("waywi-runtime-test");
    let mut rt = HeadlessRuntime::<TestApp>::new(Capabilities::default(), Vec::new())
        .expect("headless runtime starts");
    assert_eq!(*rt.state(), 0);
    rt.enqueue(Msg::Tick);
    rt.step().expect("step tick");
    assert_eq!(*rt.state(), 1);
    rt.enqueue(Msg::Opt(7));
    rt.step().expect("step opt");
    assert_eq!(*rt.state(), 8);
}
