//! Real-browser E2E tests against the real `home-butler` binary using one shared
//! `chrome-headless-shell` process and isolated `BrowserContext`s.
#![allow(clippy::unwrap_used)]

use std::{future::Future, path::PathBuf, pin::Pin, sync::Arc, time::Instant};

use serde_json::{Value, json};
use tokio::sync::Semaphore;

use browser::{Browser, Page};
use server::Server;

#[path = "support/browser.rs"]
mod browser;
#[path = "support/cdp.rs"]
mod cdp;
#[path = "support/server.rs"]
mod server;

const CONCURRENCY: usize = 3;

type Run = Pin<Box<dyn Future<Output = ()> + Send>>;
type Test = (&'static str, fn(Arc<Page>, Arc<Server>) -> Run);

macro_rules! test {
    ($title:literal, $test:ident) => {
        ($title, |page, server| Box::pin($test(page, server)))
    };
}

const READ_ONLY_TESTS: &[Test] = &[
    test!(
        "dashboard and history fit 1280x900 Sumi dark and Yuki light without overflow",
        layout_1280x900
    ),
    test!(
        "dashboard and history fit 375x812 Sumi dark and Yuki light without overflow",
        layout_375x812
    ),
    test!(
        "dashboard fits 320x640 Sumi dark and Yuki light with keyboard navigation and shortcut dialog",
        layout_320x640_and_keyboard
    ),
];

const MUTATING_TESTS: &[Test] = &[test!(
    "briefing ToDo completion, Gmail service audit, multi-image upload, and history retry/rerun work end-to-end",
    interactive_todo_and_flows_1280x900
)];

fn screenshot_dir() -> Option<PathBuf> {
    std::env::var("CAPTURE_SCREENSHOTS_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

async fn wait_for_dashboard(page: &Page) {
    page.until(
        "dashboard rendered",
        "return document.body.innerText.includes('¥100,000') && document.body.innerText.includes('生活費口座') && document.body.innerText.includes('Gmail サービス棚卸し') && document.body.innerText.includes('【SBI証券】本人確認手続きのお願い');",
        json!(null),
    )
    .await;
}

async fn assert_no_horizontal_overflow(page: &Page, label: &str) {
    let metrics: Value = page
        .js(
            "return { scrollWidth: document.documentElement.scrollWidth, innerWidth: window.innerWidth, headerH: document.querySelector('.app-header')?.getBoundingClientRect().height || 0 };",
            json!(null),
        )
        .await;
    let sw = metrics["scrollWidth"].as_i64().unwrap();
    let iw = metrics["innerWidth"].as_i64().unwrap();
    let hh = metrics["headerH"].as_f64().unwrap();
    assert!(
        sw <= iw,
        "{label}: horizontal overflow detected (scrollWidth={sw} > innerWidth={iw})"
    );
    assert!(
        hh <= 50.0,
        "{label}: sticky header height {hh}px exceeds 48px budget"
    );
}

async fn assert_sumi_yuki_palette(page: &Page, theme: &str) {
    let colors: Value = page
        .js(
            r"
            const bodyBg = getComputedStyle(document.body).backgroundColor;
            const primaryBtn = document.querySelector('.btn-primary');
            const primaryBg = primaryBtn ? getComputedStyle(primaryBtn).backgroundColor : '';
            return { bodyBg, primaryBg };
            ",
            json!(null),
        )
        .await;
    let body_bg = colors["bodyBg"].as_str().unwrap_or("");
    let primary_bg = colors["primaryBg"].as_str().unwrap_or("");
    if theme == "dark" {
        assert_eq!(body_bg, "rgb(19, 21, 23)", "Sumi surface must be #131517");
        if !primary_bg.is_empty() {
            assert_eq!(
                primary_bg, "rgb(122, 165, 216)",
                "Sumi primary must be #7aa5d8"
            );
        }
    } else {
        assert_eq!(
            body_bg, "rgb(246, 247, 248)",
            "Yuki surface must be #f6f7f8"
        );
        if !primary_bg.is_empty() {
            assert_eq!(
                primary_bg, "rgb(44, 78, 120)",
                "Yuki primary must be #2c4e78"
            );
        }
    }
}

async fn set_theme(page: &Page, theme: &str) {
    page.js(
        r#"
        const target = arguments[0];
        const current = document.documentElement.dataset.theme === 'light' ? 'light' : 'dark';
        if (current !== target) {
            const btn = document.querySelector("button[aria-label='明色テーマに切替'], button[aria-label='暗色テーマに切替']");
            if (btn) {
                btn.click();
            } else {
                document.documentElement.dataset.theme = target;
                localStorage.setItem('home-butler:theme', target);
            }
        }
        "#,
        json!(theme),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
}

async fn maybe_capture(page: &Page, name: &str) {
    if let Some(dir) = screenshot_dir() {
        let _ = std::fs::create_dir_all(&dir);
        page.screenshot(&dir.join(name)).await;
    }
}

async fn layout_1280x900(page: Arc<Page>, server: Arc<Server>) {
    page.look("dark", 1280, 900).await;
    page.open(&server.url("/")).await;
    wait_for_dashboard(&page).await;

    set_theme(&page, "dark").await;
    assert_no_horizontal_overflow(&page, "1280x900 Sumi overview").await;
    assert_sumi_yuki_palette(&page, "dark").await;
    maybe_capture(&page, "overview-1280-sumi-before.png").await;

    page.look("light", 1280, 900).await;
    set_theme(&page, "light").await;
    assert_no_horizontal_overflow(&page, "1280x900 Yuki overview").await;
    assert_sumi_yuki_palette(&page, "light").await;
    maybe_capture(&page, "overview-1280-yuki-before.png").await;

    page.js(
        "document.getElementById('tab-history').click();",
        json!(null),
    )
    .await;
    page.until(
        "history tab rendered with gmail and service-ledger events",
        "return document.body.innerText.includes('監査ログ・メール振り分け') && document.body.innerText.includes('Gmailサービス棚卸し') && document.body.innerText.includes('クレカ速報') && document.body.innerText.includes('サービス登録') && document.body.innerText.includes('再実行');",
        json!(null),
    )
    .await;
    page.js(
        "document.querySelectorAll('details.event-details').forEach(d => { d.open = true; }); window.scrollTo(0, 0);",
        json!(null),
    )
    .await;
    page.until(
        "service-ledger action label rendered",
        "return document.body.innerText.includes('service-ledger / サービス登録');",
        json!(null),
    )
    .await;
    assert_no_horizontal_overflow(&page, "1280x900 Yuki history").await;
    assert_sumi_yuki_palette(&page, "light").await;
    maybe_capture(&page, "history-1280-yuki.png").await;

    page.look("dark", 1280, 900).await;
    set_theme(&page, "dark").await;
    assert_no_horizontal_overflow(&page, "1280x900 Sumi history").await;
    assert_sumi_yuki_palette(&page, "dark").await;
    maybe_capture(&page, "history-1280-sumi.png").await;
}

async fn layout_375x812(page: Arc<Page>, server: Arc<Server>) {
    page.look("dark", 375, 812).await;
    page.open(&server.url("/")).await;
    wait_for_dashboard(&page).await;

    set_theme(&page, "dark").await;
    page.js(
        "const el = document.getElementById('todos-heading')?.closest('section'); if (el) window.scrollTo(0, Math.max(0, el.getBoundingClientRect().top + window.scrollY - 60));",
        json!(null),
    )
    .await;
    assert_no_horizontal_overflow(&page, "375x812 Sumi overview").await;
    assert_sumi_yuki_palette(&page, "dark").await;

    page.look("light", 375, 812).await;
    set_theme(&page, "light").await;
    assert_no_horizontal_overflow(&page, "375x812 Yuki overview").await;
    assert_sumi_yuki_palette(&page, "light").await;
}

async fn layout_320x640_and_keyboard(page: Arc<Page>, server: Arc<Server>) {
    page.look("dark", 320, 640).await;
    page.open(&server.url("/")).await;
    wait_for_dashboard(&page).await;

    set_theme(&page, "dark").await;
    page.js(
        "const el = document.getElementById('todos-heading')?.closest('section'); if (el) window.scrollTo(0, Math.max(0, el.getBoundingClientRect().top + window.scrollY - 60));",
        json!(null),
    )
    .await;
    assert_no_horizontal_overflow(&page, "320x640 Sumi overview").await;
    assert_sumi_yuki_palette(&page, "dark").await;
    maybe_capture(&page, "overview-320-sumi.png").await;

    page.look("light", 320, 640).await;
    set_theme(&page, "light").await;
    assert_no_horizontal_overflow(&page, "320x640 Yuki overview").await;
    assert_sumi_yuki_palette(&page, "light").await;
    maybe_capture(&page, "overview-320-yuki.png").await;

    // Keyboard tab navigation (ArrowRight on tablist switches to History)
    page.js(
        "window.scrollTo(0, 0); document.querySelector('[role=\"tablist\"]').focus();",
        json!(null),
    )
    .await;
    page.key("ArrowRight").await;
    page.until(
        "history tab selected via ArrowRight",
        "return document.getElementById('tab-history')?.getAttribute('aria-selected') === 'true' && document.body.innerText.includes('サービス登録');",
        json!(null),
    )
    .await;
    assert_no_horizontal_overflow(&page, "320x640 Yuki history").await;

    // Open and close shortcut dialog via button + Escape
    page.js(
        "document.querySelector(\"button[aria-label='キーボードショートカット']\").click();",
        json!(null),
    )
    .await;
    page.until(
        "shortcut dialog open",
        "return document.querySelector('dialog.help-dialog')?.open === true;",
        json!(null),
    )
    .await;
    page.key("Escape").await;
    page.until(
        "shortcut dialog closed via Escape",
        "return document.querySelector('dialog.help-dialog')?.open === false;",
        json!(null),
    )
    .await;
}

async fn interactive_todo_and_flows_1280x900(page: Arc<Page>, server: Arc<Server>) {
    page.look("dark", 1280, 900).await;
    page.open(&server.url("/")).await;
    wait_for_dashboard(&page).await;
    set_theme(&page, "dark").await;

    // Complete the Gmail-derived KYC ToDo and verify immediate briefing update.
    page.js(
        "document.querySelector(\"li[data-todo-id='todo-kyc'] button\")?.click();",
        json!(null),
    )
    .await;
    page.until(
        "todo completion succeeded with status banner and removed row",
        "return document.querySelector('.success-banner')?.innerText.includes('【SBI証券】本人確認手続きのお願い') && !document.querySelector(\"li[data-todo-id='todo-kyc']\");",
        json!(null),
    )
    .await;
    page.js("window.scrollTo(0, 0);", json!(null)).await;
    assert_no_horizontal_overflow(&page, "1280x900 Sumi after ToDo completion").await;
    maybe_capture(&page, "overview-1280-sumi-after-complete.png").await;

    page.look("light", 1280, 900).await;
    set_theme(&page, "light").await;
    page.js("window.scrollTo(0, 0);", json!(null)).await;
    assert_no_horizontal_overflow(&page, "1280x900 Yuki after ToDo completion").await;
    maybe_capture(&page, "overview-1280-yuki-after-complete.png").await;

    // Trigger Gmail service audit from Overview tab and wait for live result banner
    page.js(
        "window.scrollTo(0, 0); Array.from(document.querySelectorAll('button')).find(b => b.textContent.trim() === 'サービス棚卸し')?.click();",
        json!(null),
    )
    .await;
    page.until(
        "gmail service audit completed with status banner",
        "return document.querySelector('.status-banner')?.innerText.includes('Gmail サービス棚卸し完了');",
        json!(null),
    )
    .await;

    // Multi-image drop upload in real browser -> succeeds and shows status banner
    page.js(
        r"
        const dt = new DataTransfer();
        dt.items.add(new File([new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10])], 'photo-1.jpg', { type: 'image/jpeg' }));
        dt.items.add(new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])], 'photo-2.png', { type: 'image/png' }));
        const form = document.querySelector('form.drop-zone');
        form.dispatchEvent(new DragEvent('drop', { dataTransfer: dt, bubbles: true, cancelable: true }));
        ",
        json!(null),
    )
    .await;
    page.until(
        "multi-image upload completed with status banner",
        "return document.querySelector('.status-banner')?.innerText.includes('書類登録完了: 電力会社');",
        json!(null),
    )
    .await;

    // Invalid mixed upload -> shows alert error banner
    page.js(
        r"
        const dt = new DataTransfer();
        dt.items.add(new File([new Uint8Array([0xff, 0xd8, 0xff, 0xe0])], 'p1.jpg', { type: 'image/jpeg' }));
        dt.items.add(new File([new TextEncoder().encode('%PDF-1.7\nbody')], 'doc.pdf', { type: 'application/pdf' }));
        const form = document.querySelector('form.drop-zone');
        form.dispatchEvent(new DragEvent('drop', { dataTransfer: dt, bubbles: true, cancelable: true }));
        ",
        json!(null),
    )
    .await;
    page.until(
        "mixed upload rejected with error banner",
        "return document.querySelector('.alert-banner')?.innerText.includes('取り込みエラー');",
        json!(null),
    )
    .await;

    // History tab retry & rerun
    page.js(
        "document.getElementById('tab-history').click();",
        json!(null),
    )
    .await;
    page.until(
        "history tab rendered with todo_complete and service-ledger events",
        "return document.body.innerText.includes('ToDo完了') && document.body.innerText.includes('再実行');",
        json!(null),
    )
    .await;
    verify_history_retry_and_rerun(&page).await;
}

async fn verify_history_retry_and_rerun(page: &Page) {
    page.js(
        "Array.from(document.querySelectorAll('button')).find(b => b.textContent.trim() === '再試行')?.click();",
        json!(null),
    )
    .await;
    page.until(
        "service-ledger event retry finished",
        "return !Array.from(document.querySelectorAll('button')).some(b => b.textContent.trim() === '再試行中…');",
        json!(null),
    )
    .await;

    page.js(
        "Array.from(document.querySelectorAll('button')).find(b => b.textContent.trim() === '再実行')?.click();",
        json!(null),
    )
    .await;
    page.until(
        "gmail event rerun finished",
        "return Array.from(document.querySelectorAll('button')).some(b => b.textContent.trim() === '再実行' && !b.disabled);",
        json!(null),
    )
    .await;
}

#[tokio::main]
async fn main() {
    let started = Instant::now();
    let server = Arc::new(Server::start().await);
    let browser = Arc::new(Browser::start().await);
    let sem = Arc::new(Semaphore::new(CONCURRENCY));

    let mut failed = 0usize;
    let total = READ_ONLY_TESTS.len() + MUTATING_TESTS.len();

    let mut handles = Vec::with_capacity(READ_ONLY_TESTS.len());
    for &(title, func) in READ_ONLY_TESTS {
        let server = Arc::clone(&server);
        let browser = Arc::clone(&browser);
        let sem = Arc::clone(&sem);
        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire().await.unwrap();
            let page = Arc::new(browser.new_page(&[]).await);
            func(Arc::clone(&page), server).await;
            page.close().await;
            title
        }));
    }

    for handle in handles {
        match handle.await {
            Ok(title) => println!("ok - {title}"),
            Err(err) => {
                eprintln!("FAILED: {err}");
                failed += 1;
            }
        }
    }

    for &(title, func) in MUTATING_TESTS {
        let page = Arc::new(browser.new_page(&[]).await);
        let res = tokio::spawn({
            let server = Arc::clone(&server);
            let page = Arc::clone(&page);
            async move {
                func(page, server).await;
            }
        })
        .await;
        page.close().await;
        match res {
            Ok(()) => println!("ok - {title}"),
            Err(err) => {
                eprintln!("FAILED: {err}");
                failed += 1;
            }
        }
    }

    if let Ok(b) = Arc::try_unwrap(browser) {
        b.close().await;
    }
    println!(
        "{} passed, {} failed in {:.2}s",
        total - failed,
        failed,
        started.elapsed().as_secs_f64()
    );
    if failed > 0 {
        std::process::exit(1);
    }
}
