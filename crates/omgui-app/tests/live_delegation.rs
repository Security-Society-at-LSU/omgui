
#[path = "live_delegation/cases.rs"]
mod cases;
#[path = "live_delegation/evidence.rs"]
mod evidence;
#[path = "live_delegation/fixture.rs"]
mod fixture;
#[path = "live_delegation/opencode.rs"]
mod opencode;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live installed CLIs; set OMGUI_LIVE_DELEGATION=1"]
async fn live_delegation_qualification() {
    if std::env::var("OMGUI_LIVE_DELEGATION").as_deref() != Ok("1") {
        return;
    }
    let mut rows = Vec::new();
    for case in &cases::configured() {
        let row = fixture::run(case).await;
        println!("{} {:?} {}", row.case, row.status, row.reason.unwrap_or(""));
        rows.push(row);
    }
    if let Err(error) = evidence::finish(&rows) {
        panic!("live delegation qualification failed: {error}");
    }
}
