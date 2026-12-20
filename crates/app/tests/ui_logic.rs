//! Pure logic tests for the MyDLM desktop app (no window required).

use std::time::{Duration, Instant};

use mydlm_app::format;
use mydlm_app::i18n::{Lang, Strings};
use mydlm_app::model::{self, Category, Filter, JobRow, SortBy, SpeedTracker};
use mydlm_app::settings::{self, Settings};
use mydlm_core::{DownloadJob, DownloadStatus, Segment};

fn job(id: &str, name: &str, status: DownloadStatus, total: Option<u64>, done: u64) -> DownloadJob {
    let segments = match total {
        Some(t) if t > 0 => vec![Segment { index: 0, start: 0, end: t - 1, done: done.min(t) }],
        _ => vec![Segment { index: 0, start: 0, end: 0, done }],
    };
    DownloadJob {
        id: id.into(),
        url: format!("https://cdn.test/files/{name}"),
        destination: format!(r"C:\\Downloads\\{name}"),
        auto_destination: false,
        status,
        total_bytes: total,
        stream_bytes_done: 0,
        segments,
        etag: None,
        last_modified: None,
        headers: Default::default(),
        error: None,
    }
}

#[test]
fn byte_speed_and_eta_formatting() {
    assert_eq!(format::format_bytes(0), "0 B");
    assert_eq!(format::format_bytes(999), "999 B");
    assert_eq!(format::format_bytes(1024), "1.00 KB");
    assert_eq!(format::format_bytes(15 * 1024 * 1024), "15.0 MB");
    assert_eq!(format::format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
    assert_eq!(format::format_bytes(250 * 1024 * 1024 * 1024), "250 GB");
    assert_eq!(format::format_speed(0), "0 KB/s");
    assert_eq!(format::format_speed(512), "512 B/s");
    assert!(format::format_speed(5 * 1024 * 1024).ends_with("/s"));
    assert_eq!(format::format_eta(45), "45s");
    assert_eq!(format::format_eta(125), "2m 05s");
    assert_eq!(format::format_eta(3600 + 5 * 60), "1h 05m");
    assert_eq!(format::format_eta(200 * 3600), "> 99 h");
    assert_eq!(format::eta_seconds(0, Some(1000), 100), Some(10));
    assert_eq!(format::eta_seconds(0, Some(1000), 0), None);
    assert_eq!(format::eta_seconds(0, None, 100), None);
    assert_eq!(format::percent(0, Some(200)), Some(0));
    assert_eq!(format::percent(50, Some(200)), Some(25));
    assert_eq!(format::percent(300, Some(200)), Some(100));
    assert_eq!(format::percent(10, Some(0)), Some(100));
    assert_eq!(format::percent(10, None), None);
}

#[test]
fn url_helpers_and_truncation() {
    assert_eq!(format::host_of("https://user@CDN.Test:8443/a/b?x=1"), "cdn.test");
    assert_eq!(format::host_of("http://example.com"), "example.com");
    assert_eq!(format::file_name_from_url("https://x.test/a/b/movie%20one.mp4?token=1"), Some("movie one.mp4".into()));
    assert_eq!(format::file_name_from_url("https://x.test/"), None);
    assert_eq!(format::file_name_from_url("https://x.test"), None);
    assert_eq!(format::truncate_middle("short.mp4", 40), "short.mp4");
    let long = format::truncate_middle("a_very_long_file_name_that_keeps_going_and_going_forever.mp4", 30);
    assert_eq!(long.chars().count(), 30);
    assert!(long.contains('…'));
    assert!(long.ends_with(".mp4"));
    assert_eq!(format::parent_dir(r"C:\\Downloads\\sub\\file.zip"), r"C:\\Downloads\\sub");
    assert_eq!(format::parent_dir(""), "");
}

#[test]
fn languages_cover_both_codes() {
    assert_eq!(Lang::from_code("English"), Lang::English);
    assert_eq!(Lang::from_code("Roman Urdu"), Lang::RomanUrdu);
    assert_eq!(Lang::from_code("roman_urdu"), Lang::RomanUrdu);
    assert_eq!(Lang::from_code("klingon"), Lang::English);
    assert_eq!(Lang::English.code(), "English");
    assert_eq!(Lang::RomanUrdu.code(), "Roman Urdu");
    assert_ne!(Strings::EN.new_download, Strings::UR.new_download);
    assert_eq!(Lang::RomanUrdu.strings().download, "Download Shuru Karein");
    assert_eq!(Lang::English.strings().download, "Start Download");
}

#[test]
fn settings_roundtrip_sanitize_and_scheduler_window() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("settings.json");
    let mut s = Settings::default();
    s.download_dir = r"C:\\Videos".into();
    s.concurrency = 99;
    s.segments = 0;
    s.speed_limit_kbps = Some(512);
    s.scheduler_enabled = true;
    s.scheduler_start_min = 22 * 60;
    s.scheduler_end_min = 6 * 60;
    s.language = "Roman Urdu".into();
    settings::save_to(&path, &s).unwrap();
    let loaded = settings::load_from(&path);
    assert_eq!(loaded.concurrency, 16);
    assert_eq!(loaded.segments, 1);
    assert_eq!(loaded.speed_limit_kbps, Some(512));
    assert_eq!(loaded.language, "Roman Urdu");
    assert_eq!(loaded.download_dir, r"C:\\Videos");
    let mut updated = loaded.clone();
    updated.download_dir = r"D:\\Downloads".into();
    settings::save_to(&path, &updated).unwrap();
    assert_eq!(settings::load_from(&path).download_dir, r"D:\\Downloads");
    let backup = path.with_extension("json.bak");
    std::fs::rename(&path, &backup).unwrap();
    assert_eq!(settings::load_from(&path).download_dir, r"D:\\Downloads");
    std::fs::write(&path, "invalid settings").unwrap();
    assert_eq!(settings::load_from(&path).download_dir, r"D:\\Downloads");
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(&backup, &path).unwrap();

    // Overnight window 22:00 -> 06:00.
    assert!(loaded.scheduler_active(23 * 60));
    assert!(loaded.scheduler_active(2 * 60));
    assert!(!loaded.scheduler_active(12 * 60));
    assert!(!loaded.scheduler_active(6 * 60));
    // Daytime window 09:00 -> 17:00.
    let mut day = loaded.clone();
    day.scheduler_start_min = 9 * 60;
    day.scheduler_end_min = 17 * 60;
    assert!(day.scheduler_active(12 * 60));
    assert!(!day.scheduler_active(8 * 60));
    assert!(!day.scheduler_active(17 * 60));
    // Disabled and start == end.
    day.scheduler_enabled = false;
    assert!(!day.scheduler_active(12 * 60));
    day.scheduler_enabled = true;
    day.scheduler_end_min = day.scheduler_start_min;
    assert!(!day.scheduler_active(12 * 60));

    // Missing file -> defaults; corrupt file -> defaults.
    assert_eq!(settings::load_from(&dir.path().join("missing.json")), Settings::default());
    std::fs::write(&path, b"not json").unwrap();
    assert_eq!(settings::load_from(&path), Settings::default());
    assert_eq!(settings::format_minute(22 * 60 + 5), "22:05");
    assert_eq!(settings::parse_minute("06:30"), Some(390));
    assert_eq!(settings::parse_minute("24:00"), None);
    assert_eq!(settings::parse_minute("noon"), None);
}

#[test]
fn job_rows_filters_search_and_sort() {
    let db = mydlm_classify::FileTypeDb::builtin();
    let rows: Vec<JobRow> = vec![
        job("1", "clip.mp4", DownloadStatus::Downloading, Some(1000), 250),
        job("2", "song.mp3", DownloadStatus::Completed, Some(5000), 5000),
        job("3", "archive.zip", DownloadStatus::Paused, Some(20000), 1000),
        job("4", "setup.exe", DownloadStatus::Queued, None, 0),
        job("5", "broken.xyz", DownloadStatus::Failed, Some(100), 0),
        job("6", "notes.pdf", DownloadStatus::Downloading, Some(100), 100),
    ]
    .into_iter()
    .map(|j| JobRow::from_job(&db, &j))
    .collect();
    assert_eq!(rows[0].category, Category::Video);
    assert_eq!(rows[1].category, Category::Audio);
    assert_eq!(rows[2].category, Category::Archive);
    assert_eq!(rows[5].percent_label(), "100%");
    assert_eq!(rows[0].percent_label(), "25%");
    assert_eq!(rows[3].percent_label(), "");
    assert_eq!(rows[0].host, "cdn.test");

    let count = |f: Filter, q: &str| model::visible_rows(&rows, f, q, SortBy::Name).len();
    assert_eq!(count(Filter::All, ""), 6);
    assert_eq!(count(Filter::Downloading, ""), 3); // includes the queued job
    assert_eq!(count(Filter::Completed, ""), 1);
    assert_eq!(count(Filter::Paused, ""), 1);
    assert_eq!(count(Filter::Failed, ""), 1);
    assert_eq!(count(Filter::Video, ""), 1);
    assert_eq!(count(Filter::Audio, ""), 1);
    assert_eq!(count(Filter::Archives, ""), 1);
    assert_eq!(count(Filter::Programs, ""), 1);
    assert_eq!(count(Filter::All, "CLIP"), 1);
    assert_eq!(count(Filter::All, "cdn.test"), 6);
    assert_eq!(count(Filter::All, "zzz"), 0);

    let by_name = model::visible_rows(&rows, Filter::All, "", SortBy::Name);
    assert_eq!(by_name.first().unwrap().filename, "archive.zip");
    let by_size = model::visible_rows(&rows, Filter::All, "", SortBy::Size);
    assert_eq!(by_size.first().unwrap().filename, "archive.zip");
    let by_progress = model::visible_rows(&rows, Filter::All, "", SortBy::Progress);
    assert_eq!(by_progress.first().unwrap().filename, "song.mp3");
    let by_status = model::visible_rows(&rows, Filter::All, "", SortBy::Status);
    assert_eq!(by_status.first().unwrap().status, DownloadStatus::Downloading);
    assert_eq!(by_status.last().unwrap().status, DownloadStatus::Completed);
    assert_eq!(model::status_key(DownloadStatus::Muxing), "muxing");
}

#[test]
fn unknown_size_stream_progress_appears_in_job_row() {
    let db = mydlm_classify::FileTypeDb::builtin();
    let mut stream = job("stream", "stream.bin", DownloadStatus::Downloading, None, 0);
    stream.stream_bytes_done = 12_345;
    let row = JobRow::from_job(&db, &stream);
    assert_eq!(row.done, 12_345);
    assert_eq!(row.total, None);
}

#[test]
fn speed_tracker_smooths_and_drops_finished_jobs() {
    let db = mydlm_classify::FileTypeDb::builtin();
    let mut tracker = SpeedTracker::new();
    let t0 = Instant::now();
    let mut rows = vec![JobRow::from_job(&db, &job("1", "a.bin", DownloadStatus::Downloading, Some(10_000), 0))];
    let r0 = tracker.update(&rows, t0);
    assert_eq!(r0.total_bps, 0);

    rows[0].done = 1000;
    let t1 = t0 + Duration::from_secs(1);
    let r1 = tracker.update(&rows, t1);
    // 1000 B over 1s blended: 0.4*0 + 0.6*1000 = 600; total blend 0.4*0 + 0.6*600 = 360.
    assert_eq!(r1.per_job.get("1").copied(), Some(600));
    assert_eq!(r1.total_bps, 360);

    // Tiny elapsed windows do not produce spikes.
    rows[0].done = 2000;
    let r2 = tracker.update(&rows, t1 + Duration::from_millis(5));
    assert_eq!(r2.per_job.get("1").copied(), Some(600));

    // Completed jobs leave the active set and their rate disappears.
    rows[0].status = DownloadStatus::Completed;
    rows[0].done = 10_000;
    let r3 = tracker.update(&rows, t2(t1));
    assert!(r3.per_job.is_empty());
    assert!(r3.total_bps < 360);
    tracker.reset();
    assert_eq!(tracker.total_bps(), 0);
}

fn t2(t1: Instant) -> Instant {
    t1 + Duration::from_secs(1)
}

#[test]
fn client_builds_engine_enqueue_requests() {
    // Exercise the request shape through the public snapshot-free helper path:
    // invalid URLs are rejected before any pipe is touched.
    use mydlm_app::client::{Command, EngineClient};
    let client = EngineClient::spawn(Some(r"\\.\pipe\mydlm-app-unit-no-such-pipe".to_string()));
    client.send(Command::Enqueue {
        url: "ftp://bad.test/x".into(),
        destination: None,
        referer: None,
        cookie: None,
    });
    let mut toast = None;
    for _ in 0..40 {
        for ev in client.poll() {
            if let mydlm_app::client::Event::Toast(msg) = ev {
                toast = Some(msg);
            }
        }
        if toast.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let msg = toast.expect("invalid url must produce a toast");
    assert!(msg.contains("http"), "toast={msg}");
}
