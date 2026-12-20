
#[path = "live_delegation/cases.rs"]
mod cases;
#[path = "live_delegation/evidence.rs"]
mod evidence;
#[path = "live_delegation/fixture.rs"]
mod fixture;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live installed CLIs; set OMGUI_LIVE_DELEGATION=1"]
async fn live_delegation_qualification() {
    if std::env::var("OMGUI_LIVE_DELEGATION").as_deref() != Ok("1") {
        return;
    }
    let selected = cases::selected();
    let mut report = evidence::Report::default();
    for case in &selected {
        report.push(fixture::run(case).await);
    }
    if let Err(error) = report.finish(selected.len()) {
        panic!("live delegation qualification failed: {error}");
    }
}
