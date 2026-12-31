use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;

use helmroom_core::contract::{CreateMissionRequest, PROTOCOL_HEADER, PROTOCOL_VERSION};
use helmroom_core::provider::{ProviderPlan, ReasoningEffort};
use helmroom_core::types::Mission;
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::CaptainStore;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestServerHandle = (
    String,
    Arc<AppState>,
    watch::Sender<bool>,
    tempfile::TempDir,
);

async fn spawn_test_server() -> Result<TestServerHandle, String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let store =
        Arc::new(CaptainStore::open(tmp.path().join("captain.db")).map_err(|e| e.to_string())?);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let url = format!("http://{addr}");
    let supervisor = Arc::new(Supervisor::new(
        Arc::clone(&store),
        RuntimeMode::SimulatedDemo,
        url.clone(),
    ));
    let (tx, rx) = watch::channel(false);
    let state = Arc::new(
        AppState::new(
            store,
            supervisor,
            AppConfig {
                listen: addr,
                data_dir: tmp.path().to_path_buf(),
                assets_dir: None,
                secure_cookies: false,
                no_terminal: false,
                allow_unbootstrapped_loopback: true,
            },
            rx,
        )
        .map_err(|e| e.to_string())?,
    );
    let router =
        build_router(Arc::clone(&state)).into_make_service_with_connect_info::<SocketAddr>();
    let mut shut_rx = tx.subscribe();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shut_rx.changed().await;
            })
            .await;
    });
    Ok((url, state, tx, tmp))
}

fn build_minimal_pdf(page_count: usize, title: &str) -> Vec<u8> {
    let pages = page_count.max(1);
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");

    let mut offsets: Vec<usize> = vec![0];
    let font_obj_id = 3 + pages * 2;
    let info_obj_id = font_obj_id + 1;

    offsets.push(out.len());
    out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 3 + i * 2)).collect();
    offsets.push(out.len());
    out.extend_from_slice(
        format!(
            "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
            kids.join(" "),
            pages
        )
        .as_bytes(),
    );

    for i in 0..pages {
        let page_obj_id = 3 + i * 2;
        let content_obj_id = page_obj_id + 1;
        offsets.push(out.len());
        out.extend_from_slice(
            format!(
                "{page_obj_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 {font_obj_id} 0 R >> >> /Contents {content_obj_id} 0 R >>\nendobj\n"
            )
            .as_bytes(),
        );

        let stream = format!(
            "BT /F1 24 Tf 72 720 Td (Helmroom QA Page {} of {}) Tj ET\n",
            i + 1,
            pages
        );
        offsets.push(out.len());
        out.extend_from_slice(
            format!(
                "{content_obj_id} 0 obj\n<< /Length {} >>\nstream\n{stream}endstream\nendobj\n",
                stream.len()
            )
            .as_bytes(),
        );
    }

    offsets.push(out.len());
    out.extend_from_slice(
        format!(
            "{font_obj_id} 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n"
        )
        .as_bytes(),
    );

    offsets.push(out.len());
    let escaped_title = title
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)");
    out.extend_from_slice(
        format!("{info_obj_id} 0 obj\n<< /Title ({escaped_title}) >>\nendobj\n").as_bytes(),
    );

    let xref_offset = out.len();
    let total_objs = offsets.len();
    out.extend_from_slice(format!("xref\n0 {total_objs}\n").as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {total_objs} /Root 1 0 R /Info {info_obj_id} 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
        )
        .as_bytes(),
    );
    out
}

async fn create_mission(
    client: &reqwest::Client,
    url: &str,
    name: &str,
) -> Result<Mission, String> {
    client
        .post(format!("{url}/v1/missions"))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .json(&CreateMissionRequest {
            title: format!("{name} QA"),
            goal: "Verify workspace download and inline viewers".to_string(),
            repo_path: String::new(),
            target_branch: None,
            captain_provider: ProviderPlan::Claude,
            captain_model: Some("claude-sonnet-4-6".to_string()),
            captain_reasoning: Some(ReasoningEffort::Medium),
            captain_name: Some(name.to_string()),
            captain_avatar: Some("nova".to_string()),
            project_id: None,
            account_id: None,
            sandbox_profile_id: None,
        })
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn workspace_download_headers_sanitization_mime_types_and_exact_bytes() {
    let (url, state, tx, _tmp) = spawn_test_server().await.expect("spawn server");
    let client = reqwest::Client::new();
    let mission = create_mission(&client, &url, "DownloadSmith")
        .await
        .expect("create mission");
    let mid = mission.id.as_str().to_string();
    let shared_dir = state.store.shared_workspace_dir(&mission.id);
    fs::create_dir_all(shared_dir.join("reports")).expect("mkdir reports");
    fs::create_dir_all(shared_dir.join("sheets")).expect("mkdir sheets");

    let raw_svg =
        b"<svg width=\"24\" height=\"24\"><rect width=\"24\" height=\"24\"/></svg>".to_vec();
    fs::write(shared_dir.join("reports/icon.svg"), &raw_svg).expect("write svg");

    let raw_html = b"<!doctype html><html><body><h1>Exact Bytes</h1></body></html>".to_vec();
    fs::write(shared_dir.join("reports/page.html"), &raw_html).expect("write html");

    let pdf_bytes = build_minimal_pdf(2, "Quarterly Review");
    fs::write(shared_dir.join("reports/q4-budget_2026.pdf"), &pdf_bytes).expect("write pdf");

    let mime_cases = [
        (
            "sheets/model.xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        ("sheets/legacy.xls", "application/vnd.ms-excel"),
        (
            "sheets/calc.ods",
            "application/vnd.oasis.opendocument.spreadsheet",
        ),
        (
            "sheets/table.tsv",
            "text/tab-separated-values; charset=utf-8",
        ),
        (
            "reports/spec.docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        ("reports/bundle.zip", "application/zip"),
    ];
    for (rel, expected_mime) in mime_cases {
        fs::write(shared_dir.join(rel), b"PK\x03\x04stub").expect("write mime sample");
        let resp = client
            .get(format!(
                "{url}/v1/missions/{mid}/workspace/raw?path={rel}&download=1"
            ))
            .send()
            .await
            .expect("fetch download");
        assert_eq!(resp.status(), 200, "download status for {rel}");
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some(expected_mime),
            "mime for {rel}"
        );
        let disp = resp
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok())
            .expect("content-disposition");
        assert!(disp.starts_with("attachment; filename=\""), "disp={disp}");
        assert!(disp.contains("filename*=UTF-8''"), "disp={disp}");
        assert_eq!(
            resp.headers()
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
    }

    let inline_svg = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path=reports/icon.svg"
        ))
        .send()
        .await
        .expect("fetch inline svg");
    assert_eq!(inline_svg.status(), 200);
    assert!(
        inline_svg
            .headers()
            .get("content-security-policy")
            .is_some()
    );
    assert!(inline_svg.headers().get("content-disposition").is_none());
    let inline_svg_body = inline_svg.bytes().await.expect("inline svg bytes");
    assert!(
        String::from_utf8_lossy(&inline_svg_body).contains("xmlns=\"http://www.w3.org/2000/svg\""),
        "inline preview should normalize SVG xmlns"
    );

    let dl_svg = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path=reports/icon.svg&download=1"
        ))
        .send()
        .await
        .expect("fetch download svg");
    assert_eq!(dl_svg.status(), 200);
    assert!(dl_svg.headers().get("content-security-policy").is_none());
    assert_eq!(
        dl_svg
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"icon.svg\"; filename*=UTF-8''icon.svg")
    );
    assert_eq!(
        dl_svg.bytes().await.expect("dl svg bytes").as_ref(),
        raw_svg.as_slice()
    );

    let dl_html = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path=reports/page.html&download=true"
        ))
        .send()
        .await
        .expect("fetch download html");
    assert_eq!(dl_html.status(), 200);
    assert!(dl_html.headers().get("content-security-policy").is_none());
    assert_eq!(
        dl_html
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"page.html\"; filename*=UTF-8''page.html")
    );
    assert_eq!(
        dl_html.bytes().await.expect("dl html bytes").as_ref(),
        raw_html.as_slice()
    );

    let dl_pdf = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path=reports/q4-budget_2026.pdf&download=1"
        ))
        .send()
        .await
        .expect("fetch download pdf");
    assert_eq!(dl_pdf.status(), 200);
    let pdf_disp = dl_pdf
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .expect("pdf disposition");
    assert_eq!(
        pdf_disp,
        "attachment; filename=\"q4-budget_2026.pdf\"; filename*=UTF-8''q4-budget_2026.pdf"
    );
    assert_eq!(
        dl_pdf.bytes().await.expect("pdf bytes").as_ref(),
        pdf_bytes.as_slice()
    );

    let inline_pdf = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path=reports/q4-budget_2026.pdf"
        ))
        .send()
        .await
        .expect("fetch inline pdf");
    assert_eq!(inline_pdf.status(), 200);
    assert_eq!(
        inline_pdf
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("inline; filename=\"q4-budget_2026.pdf\"")
    );

    let _ = tx.send(true);
}

#[tokio::test]
async fn workspace_pdf_info_page_render_cache_openapi_and_security() {
    let (url, state, tx, tmp) = spawn_test_server().await.expect("spawn server");
    let client = reqwest::Client::new();
    let mission_a = create_mission(&client, &url, "PdfAlpha")
        .await
        .expect("create mission a");
    let mission_b = create_mission(&client, &url, "PdfBeta")
        .await
        .expect("create mission b");
    let mid_a = mission_a.id.as_str().to_string();
    let mid_b = mission_b.id.as_str().to_string();

    let shared_a = state.store.shared_workspace_dir(&mission_a.id);
    fs::create_dir_all(shared_a.join("docs")).expect("mkdir docs");
    let pdf_bytes = build_minimal_pdf(3, "Helmroom Deck");
    fs::write(shared_a.join("docs/deck.pdf"), &pdf_bytes).expect("write deck.pdf");
    fs::write(shared_a.join("docs/fake.pdf"), b"not actually a pdf").expect("write fake.pdf");
    fs::write(shared_a.join("docs/notes.txt"), b"plain text notes").expect("write notes.txt");

    let openapi: Value = client
        .get(format!("{url}/v1/openapi.json"))
        .send()
        .await
        .expect("openapi")
        .json()
        .await
        .expect("openapi json");
    assert!(openapi["paths"]["/v1/missions/{id}/workspace/pdf-info"].is_object());
    assert!(openapi["paths"]["/v1/missions/{id}/workspace/pdf-page"].is_object());

    let info_resp = client
        .get(format!(
            "{url}/v1/missions/{mid_a}/workspace/pdf-info?path=docs/deck.pdf"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("pdf-info");
    assert_eq!(info_resp.status(), 200);
    let info: Value = info_resp.json().await.expect("pdf-info json");
    assert_eq!(info["page_count"], 3);
    assert_eq!(info["max_render_pages"], 50);
    if info["title"].is_string() {
        assert_eq!(info["title"], "Helmroom Deck");
    }

    if info["renderer_available"] == Value::Bool(true) {
        let p1 = client
            .get(format!(
                "{url}/v1/missions/{mid_a}/workspace/pdf-page?path=docs/deck.pdf&page=1&dpi=144"
            ))
            .send()
            .await
            .expect("pdf-page 1");
        assert_eq!(p1.status(), 200);
        assert_eq!(
            p1.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("image/png")
        );
        assert_eq!(
            p1.headers()
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        let p1_bytes = p1.bytes().await.expect("p1 bytes");
        assert!(
            p1_bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "expected valid PNG header"
        );

        let p3 = client
            .get(format!(
                "{url}/v1/missions/{mid_a}/workspace/pdf-page?path=docs/deck.pdf&page=3&dpi=999"
            ))
            .send()
            .await
            .expect("pdf-page 3 clamped dpi");
        assert_eq!(p3.status(), 200);
        assert!(
            p3.bytes()
                .await
                .expect("p3 bytes")
                .starts_with(b"\x89PNG\r\n\x1a\n")
        );

        let cache_dir = tmp.path().join("pdf_cache");
        let cached_pngs = fs::read_dir(&cache_dir)
            .expect("pdf_cache dir")
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("png"))
            .count();
        assert!(
            cached_pngs >= 2,
            "expected cached png entries, found {cached_pngs}"
        );

        let p0 = client
            .get(format!(
                "{url}/v1/missions/{mid_a}/workspace/pdf-page?path=docs/deck.pdf&page=0"
            ))
            .send()
            .await
            .expect("pdf-page 0");
        assert_eq!(p0.status(), 400);

        let p_oob = client
            .get(format!(
                "{url}/v1/missions/{mid_a}/workspace/pdf-page?path=docs/deck.pdf&page=4"
            ))
            .send()
            .await
            .expect("pdf-page 4");
        assert_eq!(p_oob.status(), 400);

        let p_over_hard = client
            .get(format!(
                "{url}/v1/missions/{mid_a}/workspace/pdf-page?path=docs/deck.pdf&page=201"
            ))
            .send()
            .await
            .expect("pdf-page 201");
        assert_eq!(p_over_hard.status(), 400);
    }

    let traversal_info = client
        .get(format!(
            "{url}/v1/missions/{mid_a}/workspace/pdf-info?path=../docs/deck.pdf"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("traversal pdf-info");
    assert!(traversal_info.status().is_client_error());

    let traversal_page = client
        .get(format!(
            "{url}/v1/missions/{mid_a}/workspace/pdf-page?path=../../etc/passwd&page=1"
        ))
        .send()
        .await
        .expect("traversal pdf-page");
    assert!(traversal_page.status().is_client_error());

    let non_pdf_info = client
        .get(format!(
            "{url}/v1/missions/{mid_a}/workspace/pdf-info?path=docs/notes.txt"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("non-pdf info");
    assert_eq!(non_pdf_info.status(), 400);

    let fake_pdf_info = client
        .get(format!(
            "{url}/v1/missions/{mid_a}/workspace/pdf-info?path=docs/fake.pdf"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("fake pdf info");
    assert_eq!(fake_pdf_info.status(), 400);

    let fake_pdf_page = client
        .get(format!(
            "{url}/v1/missions/{mid_a}/workspace/pdf-page?path=docs/fake.pdf&page=1"
        ))
        .send()
        .await
        .expect("fake pdf page");
    assert_eq!(fake_pdf_page.status(), 400);

    let cross_mission = client
        .get(format!(
            "{url}/v1/missions/{mid_b}/workspace/pdf-info?path=docs/deck.pdf"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("cross-mission pdf-info");
    assert_eq!(cross_mission.status(), 404);

    let _ = tx.send(true);
}

#[tokio::test]
async fn inline_workspace_files_never_run_scripts_on_the_console_origin() {
    let (url, state, tx, _tmp) = spawn_test_server().await.expect("spawn server");
    let client = reqwest::Client::new();
    let mission = create_mission(&client, &url, "SandboxSmith")
        .await
        .expect("create mission");
    let mid = mission.id.as_str().to_string();
    let shared_dir = state.store.shared_workspace_dir(&mission.id);
    fs::create_dir_all(&shared_dir).expect("mkdir shared");

    let sandboxed = [
        "a.xml", "a.svg", "a.html", "a.js", "a.css", "a.json", "a.md", "a.txt", "a.csv", "a.xhtml",
        "a.bin",
    ];
    let unrestricted = ["a.png", "a.mp4", "a.mp3", "a.pdf"];
    for rel in sandboxed.iter().chain(&unrestricted) {
        fs::write(shared_dir.join(rel), b"<x/>").expect("write sample");
        for route in [
            format!("{url}/v1/missions/{mid}/workspace/raw?path={rel}"),
            format!("{url}/v1/missions/{mid}/workspace/asset/{rel}"),
        ] {
            for range in [None, Some("bytes=0-1")] {
                let mut req = client.get(&route);
                if let Some(range) = range {
                    req = req.header("Range", range);
                }
                let resp = req.send().await.expect("fetch inline file");
                assert!(
                    resp.status().is_success(),
                    "{route} {range:?}: {}",
                    resp.status()
                );
                let csp = resp
                    .headers()
                    .get("content-security-policy")
                    .and_then(|v| v.to_str().ok());
                if unrestricted.contains(rel) {
                    assert_eq!(csp, None, "{route} {range:?}");
                } else {
                    let csp = csp.unwrap_or_else(|| panic!("{route} {range:?} has no policy"));
                    let allows_scripts = csp.contains("allow-scripts");
                    assert!(
                        csp.starts_with("sandbox") && csp.contains("default-src 'none'"),
                        "{route}: {csp}"
                    );
                    assert!(!csp.contains("allow-same-origin"), "{route}: {csp}");
                    assert_eq!(allows_scripts, *rel == "a.html", "{route}: {csp}");
                }
            }
        }
    }
    let _ = tx.send(true);
}

#[tokio::test]
async fn workspace_streaming_download_has_no_legacy_64mb_or_256mb_limit() {
    use std::io::{Seek, SeekFrom, Write};

    let (url, state, tx, _tmp) = spawn_test_server().await.expect("spawn server");
    let client = reqwest::Client::new();
    let mission = create_mission(&client, &url, "StreamDownloadSmith")
        .await
        .expect("create mission");
    let mid = mission.id.as_str().to_string();
    let shared_dir = state.store.shared_workspace_dir(&mission.id);
    fs::create_dir_all(shared_dir.join("exports")).expect("mkdir exports");

    // 1. 70 MiB file (exceeds legacy 50 MiB desktop cap and 64 MiB server non-range cap):
    //    verify full streaming GET ?download=1 delivers exact length and head/mid/tail markers.
    const SEVENTY_MIB: u64 = 70 * 1024 * 1024;
    let large_path = shared_dir.join("exports/bundle-70mb.bin");
    {
        let mut f = fs::File::create(&large_path).expect("create 70mb");
        f.set_len(SEVENTY_MIB).expect("set_len 70mb");
        f.seek(SeekFrom::Start(0)).expect("seek start");
        f.write_all(b"HELMROOM-START70").expect("write start");
        f.seek(SeekFrom::Start(35 * 1024 * 1024)).expect("seek mid");
        f.write_all(b"HELMROOM-MIDDL70").expect("write mid");
        f.seek(SeekFrom::Start(SEVENTY_MIB - 16)).expect("seek end");
        f.write_all(b"HELMROOM-ENDED70").expect("write end");
        f.flush().expect("flush 70mb");
    }

    let mut dl_resp = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path=exports/bundle-70mb.bin&download=1"
        ))
        .send()
        .await
        .expect("download 70mb");
    assert_eq!(dl_resp.status(), 200);
    assert_eq!(
        dl_resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()),
        Some("73400320")
    );
    assert_eq!(
        dl_resp
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"bundle-70mb.bin\"; filename*=UTF-8''bundle-70mb.bin")
    );
    let mut received: u64 = 0;
    let mut head = Vec::with_capacity(16);
    let mut mid_bytes = Vec::with_capacity(16);
    let mut tail = Vec::with_capacity(16);
    let mid_start: u64 = 35 * 1024 * 1024;
    let tail_start: u64 = SEVENTY_MIB - 16;
    while let Some(chunk) = dl_resp.chunk().await.expect("read download chunk") {
        let chunk_start = received;
        let chunk_end = received + chunk.len() as u64;
        for (target_start, out) in [
            (0u64, &mut head),
            (mid_start, &mut mid_bytes),
            (tail_start, &mut tail),
        ] {
            let target_end = target_start + 16;
            let overlap_start = chunk_start.max(target_start);
            let overlap_end = chunk_end.min(target_end);
            if overlap_start < overlap_end {
                let s = usize::try_from(overlap_start - chunk_start).expect("slice start");
                let e = usize::try_from(overlap_end - chunk_start).expect("slice end");
                out.extend_from_slice(&chunk[s..e]);
            }
        }
        received = chunk_end;
    }
    assert_eq!(received, SEVENTY_MIB);
    assert_eq!(head.as_slice(), b"HELMROOM-START70");
    assert_eq!(mid_bytes.as_slice(), b"HELMROOM-MIDDL70");
    assert_eq!(tail.as_slice(), b"HELMROOM-ENDED70");

    // 2. 300 MiB sparse binary archive (exceeds legacy 256 MiB cap):
    //    verify metadata inspection, HEAD preflight Content-Length, and tail Range streaming all succeed.
    const THREE_HUNDRED_MIB: u64 = 300 * 1024 * 1024;
    let huge_path = shared_dir.join("exports/recording-300mb.mp4");
    {
        let mut f = fs::File::create(&huge_path).expect("create 300mb");
        f.set_len(THREE_HUNDRED_MIB).expect("set_len 300mb");
        f.seek(SeekFrom::Start(THREE_HUNDRED_MIB - 16))
            .expect("seek 300mb end");
        f.write_all(b"HELMROOM-TAIL300").expect("write 300mb end");
        f.flush().expect("flush 300mb");
    }

    let meta_resp = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/file?path=exports/recording-300mb.mp4"
        ))
        .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
        .send()
        .await
        .expect("read 300mb metadata");
    assert_eq!(meta_resp.status(), 200);
    let meta: Value = meta_resp.json().await.expect("parse 300mb metadata");
    assert_eq!(meta["is_binary"], true);
    assert_eq!(meta["size_bytes"], THREE_HUNDRED_MIB);

    let head_resp = client
        .head(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path=exports/recording-300mb.mp4&download=1"
        ))
        .send()
        .await
        .expect("head 300mb");
    assert_eq!(head_resp.status(), 200);
    assert_eq!(
        head_resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()),
        Some("314572800")
    );

    let range_resp = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path=exports/recording-300mb.mp4"
        ))
        .header(
            "Range",
            format!("bytes={}-{}", THREE_HUNDRED_MIB - 16, THREE_HUNDRED_MIB - 1),
        )
        .send()
        .await
        .expect("range 300mb");
    assert_eq!(range_resp.status(), 206);
    assert_eq!(
        range_resp.bytes().await.expect("range tail bytes").as_ref(),
        b"HELMROOM-TAIL300"
    );

    // 3. Empty 0-byte download returns 200 with Content-Length: 0.
    fs::write(shared_dir.join("exports/empty.bin"), b"").expect("write empty");
    let empty_resp = client
        .get(format!(
            "{url}/v1/missions/{mid}/workspace/raw?path=exports/empty.bin&download=1"
        ))
        .send()
        .await
        .expect("download empty");
    assert_eq!(empty_resp.status(), 200);
    assert_eq!(
        empty_resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()),
        Some("0")
    );
    assert!(empty_resp.bytes().await.expect("empty bytes").is_empty());

    let _ = tx.send(true);
}

#[tokio::test]
async fn open_ended_media_range_requests_stream_past_legacy_4mb_chunk_cap() {
    use std::io::{Seek, SeekFrom, Write};

    let (url, state, tx, _tmp) = spawn_test_server().await.expect("spawn server");
    let client = reqwest::Client::new();
    let mission = create_mission(&client, &url, "MediaRangeSmith")
        .await
        .expect("create mission");
    let mid = mission.id.as_str().to_string();
    let shared_dir = state.store.shared_workspace_dir(&mission.id);
    fs::create_dir_all(shared_dir.join("media")).expect("mkdir media");

    const TWELVE_MIB: u64 = 12 * 1024 * 1024;
    const FIVE_MIB: u64 = 5 * 1024 * 1024;
    let video_path = shared_dir.join("media/clip-12mb.webm");
    {
        let mut f = fs::File::create(&video_path).expect("create 12mb webm");
        f.set_len(TWELVE_MIB).expect("set_len 12mb");
        f.seek(SeekFrom::Start(0)).expect("seek start");
        f.write_all(b"WEBM-HEAD-MARKER").expect("write head");
        f.seek(SeekFrom::Start(FIVE_MIB)).expect("seek 5mb");
        f.write_all(b"WEBM-PAST4M-MARK").expect("write 5mb");
        f.seek(SeekFrom::Start(TWELVE_MIB - 16)).expect("seek end");
        f.write_all(b"WEBM-TAIL-MARKER").expect("write tail");
        f.flush().expect("flush 12mb");
    }

    let raw_url = format!("{url}/v1/missions/{mid}/workspace/raw?path=media/clip-12mb.webm");

    // 1. Open-ended `Range: bytes=0-` (exact request WebKitGTK/GStreamer sends for <video>)
    //    must stream the entire 12 MiB file without truncating at 4 MiB.
    let mut full_range = client
        .get(&raw_url)
        .header("Range", "bytes=0-")
        .send()
        .await
        .expect("open-ended range 0-");
    assert_eq!(full_range.status(), 206);
    assert_eq!(
        full_range
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some("bytes 0-12582911/12582912")
    );
    assert_eq!(
        full_range
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()),
        Some("12582912")
    );
    let mut received: u64 = 0;
    let mut head = Vec::with_capacity(16);
    let mut past_4m = Vec::with_capacity(16);
    let mut tail = Vec::with_capacity(16);
    while let Some(chunk) = full_range.chunk().await.expect("read open-ended chunk") {
        let s_pos = received;
        let e_pos = received + chunk.len() as u64;
        for (target_start, out) in [
            (0u64, &mut head),
            (FIVE_MIB, &mut past_4m),
            (TWELVE_MIB - 16, &mut tail),
        ] {
            let target_end = target_start + 16;
            let ov_s = s_pos.max(target_start);
            let ov_e = e_pos.min(target_end);
            if ov_s < ov_e {
                let a = usize::try_from(ov_s - s_pos).expect("slice start");
                let b = usize::try_from(ov_e - s_pos).expect("slice end");
                out.extend_from_slice(&chunk[a..b]);
            }
        }
        received = e_pos;
    }
    assert_eq!(received, TWELVE_MIB);
    assert_eq!(head.as_slice(), b"WEBM-HEAD-MARKER");
    assert_eq!(past_4m.as_slice(), b"WEBM-PAST4M-MARK");
    assert_eq!(tail.as_slice(), b"WEBM-TAIL-MARKER");

    // 2. Mid-video seek `Range: bytes=5242880-` streams exact remaining 7 MiB through EOF.
    let mut seek_resp = client
        .get(&raw_url)
        .header("Range", format!("bytes={FIVE_MIB}-"))
        .send()
        .await
        .expect("seek range");
    assert_eq!(seek_resp.status(), 206);
    assert_eq!(
        seek_resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some("bytes 5242880-12582911/12582912")
    );
    let mut seek_received: u64 = 0;
    let mut seek_head = Vec::with_capacity(16);
    let mut seek_tail = Vec::with_capacity(16);
    let expected_seek_len = TWELVE_MIB - FIVE_MIB;
    while let Some(chunk) = seek_resp.chunk().await.expect("read seek chunk") {
        let s_pos = seek_received;
        let e_pos = seek_received + chunk.len() as u64;
        for (target_start, out) in [
            (0u64, &mut seek_head),
            (expected_seek_len - 16, &mut seek_tail),
        ] {
            let target_end = target_start + 16;
            let ov_s = s_pos.max(target_start);
            let ov_e = e_pos.min(target_end);
            if ov_s < ov_e {
                let a = usize::try_from(ov_s - s_pos).expect("slice start");
                let b = usize::try_from(ov_e - s_pos).expect("slice end");
                out.extend_from_slice(&chunk[a..b]);
            }
        }
        seek_received = e_pos;
    }
    assert_eq!(seek_received, expected_seek_len);
    assert_eq!(seek_head.as_slice(), b"WEBM-PAST4M-MARK");
    assert_eq!(seek_tail.as_slice(), b"WEBM-TAIL-MARKER");

    // 3. Suffix range `Range: bytes=-16` returns exact tail marker.
    let suffix_resp = client
        .get(&raw_url)
        .header("Range", "bytes=-16")
        .send()
        .await
        .expect("suffix range");
    assert_eq!(suffix_resp.status(), 206);
    assert_eq!(
        suffix_resp.bytes().await.expect("suffix bytes").as_ref(),
        b"WEBM-TAIL-MARKER"
    );

    // 4. Out-of-bounds range returns 416 with total length.
    let oob_resp = client
        .get(&raw_url)
        .header("Range", format!("bytes={TWELVE_MIB}-"))
        .send()
        .await
        .expect("oob range");
    assert_eq!(oob_resp.status(), 416);
    assert_eq!(
        oob_resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some("bytes */12582912")
    );

    let _ = tx.send(true);
}

#[tokio::test]
async fn thumbnails_keep_scope_dimensions_and_cache_identity()
-> Result<(), Box<dyn std::error::Error>> {
    use helmroom_core::auth::{ActorType, Principal, Scope};
    use image::{DynamicImage, ImageFormat, ImageReader};
    use std::io::Cursor;

    let (url, state, tx, tmp) = spawn_test_server().await?;
    let client = reqwest::Client::new();
    let mission = create_mission(&client, &url, "Images").await?;
    let other = create_mission(&client, &url, "Other").await?;
    let root = state.store.shared_workspace_dir(&mission.id);
    fs::create_dir_all(root.join("images"))?;
    let endpoint = format!("{url}/v1/missions/{}/workspace/thumb", mission.id.as_str());
    let src = root.join("images/wide.png");
    let img = DynamicImage::new_rgb8(1200, 600);
    img.save(&src)?;
    let get = |path: &str| client.get(format!("{endpoint}?path={path}"));
    let first = get("images/wide.png").send().await?;
    assert_eq!(first.status(), 200);
    assert_eq!(first.headers()["cache-control"], "private, max-age=3600");
    assert_eq!(first.headers()["content-type"], "image/png");
    let bytes = first.bytes().await?;
    assert_eq!(
        ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Png).into_dimensions()?,
        (480, 240)
    );
    let cache = tmp.path().join("thumbnails");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("images/wide.png", root.join("alias.png"))?;
        // Raw downloads refuse a link at the last component, even within the
        // workspace. A link to an in-scope parent directory is permitted.
        let raw = client
            .get(format!(
                "{}?path=alias.png",
                endpoint.replace("/thumb", "/raw")
            ))
            .send()
            .await?;
        assert!(raw.status().is_client_error());
        assert_eq!(get("alias.png").send().await?.status(), raw.status());
        std::os::unix::fs::symlink("images", root.join("album"))?;
        assert_eq!(
            bytes,
            get("album/wide.png")
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await?
        );
    }
    let cached = fs::read_dir(&cache)?
        .next()
        .ok_or("missing thumbnail")??
        .path();
    let modified = fs::metadata(&cached)?.modified()?;
    assert_eq!(bytes, get("images/wide.png").send().await?.bytes().await?);
    assert_eq!(fs::metadata(&cached)?.modified()?, modified);
    assert_eq!(fs::read_dir(&cache)?.count(), 1);
    for (width, expected) in [(-1, 64), (2000, 1024)] {
        let bytes = client
            .get(format!("{endpoint}?path=images/wide.png&w={width}"))
            .send()
            .await?
            .bytes()
            .await?;
        assert_eq!(image::load_from_memory(&bytes)?.width(), expected);
    }
    DynamicImage::new_rgb8(40, 30).save(&src)?;
    let bytes = get("images/wide.png").send().await?.bytes().await?;
    assert_eq!(image::load_from_memory(&bytes)?.width(), 40);
    for path in ["small.webp", "small.jpg"] {
        DynamicImage::new_rgb8(40, 30).save(root.join(path))?;
        assert_eq!(get(path).send().await?.status(), 200);
    }
    for (name, body) in [
        ("vector.svg", "<svg/>"),
        ("report.pdf", "%PDF-1.7"),
        ("bad.png", "broken"),
    ] {
        fs::write(root.join(name), body)?;
        let response = get(name).send().await?;
        assert_eq!(response.status(), 415);
        assert!(
            !response
                .text()
                .await?
                .contains(root.to_string_lossy().as_ref())
        );
    }
    assert_eq!(
        get("images/wide.png")
            .bearer_auth(uuid::Uuid::new_v4())
            .send()
            .await?
            .status(),
        401
    );
    let op = Principal::operator(mission.workspace_id.clone(), "test");
    let (_, token) = state.store.mint_token(
        &op,
        "other",
        ActorType::Captain,
        other.id.as_str(),
        Some(&other.id),
        None,
        Scope::captain_scopes(),
        None,
    )?;
    assert_eq!(
        get("images/wide.png")
            .bearer_auth(token)
            .send()
            .await?
            .status(),
        403
    );
    assert!(get("../wide.png").send().await?.status().is_client_error());
    #[cfg(unix)]
    {
        img.save(tmp.path().join("outside.png"))?;
        std::os::unix::fs::symlink(tmp.path().join("outside.png"), root.join("link.png"))?;
        assert!(get("link.png").send().await?.status().is_client_error());
    }
    tx.send(true)?;
    Ok(())
}

#[tokio::test]
async fn lite_missions_and_forward_chat_keep_the_wire_schema()
-> Result<(), Box<dyn std::error::Error>> {
    use helmroom_core::Principal;
    use helmroom_core::contract::{ListChatResponse, MissionDetailResponse};

    let (url, state, tx, _tmp) = spawn_test_server().await?;
    let client = reqwest::Client::new();
    let mission = create_mission(&client, &url, "Delta").await?;
    let op = Principal::operator(mission.workspace_id.clone(), "test");
    let worker = state.store.spawn_worker(
        &op,
        &mission.id,
        "Worker",
        &"task".repeat(1024),
        ProviderPlan::Claude,
    )?;
    let endpoint = format!("{url}/v1/missions/{}", mission.id.as_str());
    let lite = client
        .get(format!("{endpoint}?lite=true"))
        .send()
        .await?
        .error_for_status()?
        .json::<MissionDetailResponse>()
        .await?;
    assert_eq!(lite.workers[0].id, worker.id);
    assert!(lite.workers[0].prompt.is_empty());
    assert_eq!(lite.workers[0].model, worker.model);
    let full = client
        .get(endpoint)
        .send()
        .await?
        .error_for_status()?
        .json::<MissionDetailResponse>()
        .await?;
    assert_eq!(full.workers[0].prompt, worker.prompt);
    let mut ids = Vec::new();
    for message in ["a", "b", "c", "d"] {
        ids.push(
            state
                .store
                .send_chat_message(&op, &mission.id, None, None, None, message)?
                .id,
        );
    }
    let forward = format!(
        "{url}/v1/chat?mission_id={}&limit=2&after_id={}",
        mission.id.as_str(),
        ids[0]
    );
    let page = client
        .get(&forward)
        .send()
        .await?
        .error_for_status()?
        .json::<ListChatResponse>()
        .await?;
    assert!(page.has_more);
    assert_eq!(
        page.messages.iter().map(|m| &m.id).collect::<Vec<_>>(),
        [&ids[1], &ids[2]]
    );
    assert_eq!(
        client
            .get(format!("{forward}&before_id={}", ids[3]))
            .send()
            .await?
            .status(),
        400
    );
    tx.send(true)?;
    Ok(())
}

#[tokio::test]
#[ignore = "isolated thumbnail benchmark, run in release mode"]
async fn thumbnail_latency() -> Result<(), Box<dyn std::error::Error>> {
    let (url, state, tx, _tmp) = spawn_test_server().await?;
    let client = reqwest::Client::new();
    let mission = create_mission(&client, &url, "Images").await?;
    let root = state.store.shared_workspace_dir(&mission.id);
    fs::create_dir_all(&root)?;
    image::RgbImage::from_fn(2560, 1440, |x, y| {
        image::Rgb([
            x.to_le_bytes()[0],
            y.to_le_bytes()[0],
            (x ^ y).to_le_bytes()[0],
        ])
    })
    .save(root.join("large.png"))?;
    let raw = format!(
        "{url}/v1/missions/{}/workspace/raw?path=large.png",
        mission.id.as_str()
    );
    let thumb = raw.replace("/raw?", "/thumb?");
    for (name, url, count) in [
        ("raw", &raw, 101),
        ("cold", &thumb, 1),
        ("cached", &thumb, 101),
    ] {
        let mut times = Vec::new();
        let mut len = 0;
        for _ in 0..count {
            let start = std::time::Instant::now();
            let bytes = client
                .get(url)
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await?;
            len = bytes.len();
            times.push(start.elapsed());
        }
        times.sort_unstable();
        eprintln!(
            "{name}: {len} bytes, p50 {:?}, p99 {:?}",
            times[count / 2],
            times[count * 99 / 100]
        );
    }
    #[cfg(target_os = "linux")]
    for line in fs::read_to_string("/proc/self/status")?
        .lines()
        .filter(|l| l.starts_with("VmHWM:") || l.starts_with("VmRSS:"))
    {
        eprintln!("{line}");
    }
    tx.send(true)?;
    Ok(())
}
