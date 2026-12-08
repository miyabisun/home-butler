//! Pure, LLM-free static extraction of contracted/registered services from Gmail
//! message headers (`From`, `Subject`, `Date`, `Message-ID`, `List-Unsubscribe`, `List-Id`).

use crate::{
    domain::{normalize_service_origin, sanitize_service_name},
    email_classifier::{
        domain_matches, infer_known_domain_service_name, is_verified_sender_domain,
    },
    email_parse::ParsedEmailHeaders,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceAuditCandidate {
    /// Canonical deduplication key (lowercase root domain).
    pub dedup_key: String,
    pub service_name: String,
    pub website_url: String,
    pub root_domain: String,
    pub received_at: String,
}

const MULTI_PART_PUBLIC_SUFFIXES: &[&str] = &[
    "co.jp", "ne.jp", "or.jp", "go.jp", "ac.jp", "ed.jp", "gr.jp", "lg.jp", "ad.jp", "co.uk",
    "org.uk", "ac.uk", "gov.uk", "com.au", "net.au", "org.au", "com.tw", "com.cn", "com.sg",
    "com.hk", "co.kr", "com.br", "co.nz",
];

const PERSONAL_EMAIL_DOMAINS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "yahoo.co.jp",
    "yahoo.com",
    "ymail.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "outlook.com",
    "outlook.jp",
    "hotmail.com",
    "hotmail.co.jp",
    "live.com",
    "live.jp",
    "msn.com",
    "proton.me",
    "protonmail.com",
    "ezweb.ne.jp",
    "softbank.ne.jp",
    "i.softbank.jp",
    "nifty.com",
    "ocn.ne.jp",
    "biglobe.ne.jp",
    "so-net.ne.jp",
    "aol.com",
    "zoho.com",
    "gmx.com",
    "yandex.com",
];

const AD_AND_ESP_RELAY_DOMAINS: &[&str] = &[
    "sendgrid.net",
    "mailchimp.com",
    "mcsv.net",
    "mcdlv.net",
    "rsgsv.net",
    "list-manage.com",
    "amazonses.com",
    "mailgun.org",
    "mailgun.net",
    "sparkpostmail.com",
    "mandrillapp.com",
    "postmarkapp.com",
    "sendinblue.com",
    "brevo.com",
    "constantcontact.com",
    "hubspotemail.net",
    "hs-send.com",
    "marketo.org",
    "mktomail.com",
    "exacttarget.com",
    "mailjet.com",
    "klaviyomail.com",
    "cmail19.com",
    "cmail20.com",
    "createsend.com",
    "bmsend.com",
    "benchmarkemail.com",
    "cuenote.jp",
    "blastmail.jp",
    "bme.jp",
    "mpse.jp",
    "mail-d.jp",
    "dmail.jp",
    "smktg.jp",
    "k-bm.jp",
    "satori.marketing",
    "b-mailer.jp",
    "msg-mail.jp",
    "secureserver.net",
];

const MAILING_LIST_DOMAINS: &[&str] = &[
    "googlegroups.com",
    "yahoogroups.com",
    "freeml.com",
    "groups.io",
];

/// Extracts the canonical registrable root domain from a sender domain (e.g.
/// `mail.billing.example.co.jp` -> `example.co.jp`, `notify.netflix.com` -> `netflix.com`).
#[must_use]
pub fn extract_root_domain(domain: &str) -> Option<String> {
    let cleaned = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if cleaned.is_empty()
        || cleaned.len() > 253
        || cleaned.contains('@')
        || cleaned.contains(':')
        || cleaned.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let labels: Vec<&str> = cleaned.split('.').collect();
    if labels.len() < 2
        || labels.iter().any(|l| {
            l.is_empty()
                || l.starts_with('-')
                || l.ends_with('-')
                || !l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    // Reject bare IPv4 addresses (all-digit TLD).
    if labels
        .last()
        .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }

    let last_two = format!("{}.{}", labels[labels.len() - 2], labels[labels.len() - 1]);
    if MULTI_PART_PUBLIC_SUFFIXES.contains(&last_two.as_str()) {
        if labels.len() >= 3 {
            return Some(format!("{}.{last_two}", labels[labels.len() - 3]));
        }
        return None;
    }
    Some(last_two)
}

/// Returns true if the sender belongs to a personal webmail provider, ad/ESP relay,
/// or mailing-list host that must be excluded from service inventory.
#[must_use]
pub fn is_excluded_sender(headers: &ParsedEmailHeaders, root_domain: &str) -> bool {
    if headers.has_list_id {
        return true;
    }
    if domain_matches(&headers.from_domain, PERSONAL_EMAIL_DOMAINS)
        || domain_matches(root_domain, PERSONAL_EMAIL_DOMAINS)
        || domain_matches(&headers.from_domain, AD_AND_ESP_RELAY_DOMAINS)
        || domain_matches(root_domain, AD_AND_ESP_RELAY_DOMAINS)
        || domain_matches(&headers.from_domain, MAILING_LIST_DOMAINS)
        || domain_matches(root_domain, MAILING_LIST_DOMAINS)
    {
        return true;
    }
    // Personal mobile carrier addresses on docomo.ne.jp unless sent from an institutional prefix/subdomain.
    if headers.from_domain.eq_ignore_ascii_case("docomo.ne.jp") {
        let local = headers.from_email.split_once('@').map_or("", |(l, _)| l);
        let institutional = matches!(
            local,
            "info" | "noreply" | "no-reply" | "billing" | "support" | "notice" | "mail"
        );
        if !institutional {
            return true;
        }
    }
    false
}

/// Deterministically extracts a contracted/registered service candidate from email headers
/// without invoking any LLM. Returns `None` for personal mail, ad relays, mailing lists,
/// promotional newsletters, OTP/security alerts, or non-contractual subjects.
#[must_use]
pub fn extract_service_candidate_from_headers(
    headers: &ParsedEmailHeaders,
) -> Option<ServiceAuditCandidate> {
    let root_domain = extract_root_domain(&headers.from_domain)?;
    if is_excluded_sender(headers, &root_domain) {
        return None;
    }
    let website_url = normalize_service_origin(&format!("https://{root_domain}"))?;

    let subject = headers.subject.trim();
    if subject.is_empty()
        || is_reply_or_forward_subject(subject)
        || is_excluded_noise_subject(subject)
    {
        return None;
    }

    let has_contract_signal = has_contract_or_billing_subject(subject);
    if !has_contract_signal {
        return None;
    }
    // If List-Unsubscribe is present, require a strong registration/billing/contract signal
    // and reject promotional subjects even if they contain incidental words.
    if headers.has_list_unsubscribe && is_promotional_subject(subject) {
        return None;
    }
    if is_promotional_subject(subject) && !is_verified_sender_domain(&headers.from_domain) {
        return None;
    }

    let service_name = derive_service_name_from_headers(headers, &root_domain)?;
    Some(ServiceAuditCandidate {
        dedup_key: root_domain.clone(),
        service_name,
        website_url,
        root_domain,
        received_at: headers.received_at.clone(),
    })
}

fn is_reply_or_forward_subject(subject: &str) -> bool {
    let lower = subject.to_ascii_lowercase();
    lower.starts_with("re:")
        || lower.starts_with("re :")
        || lower.starts_with("fwd:")
        || lower.starts_with("fw:")
        || subject.starts_with("返信:")
        || subject.starts_with("返信：")
        || subject.starts_with("転送:")
        || subject.starts_with("転送：")
}

fn is_excluded_noise_subject(subject: &str) -> bool {
    let lower = subject.to_ascii_lowercase();
    let noise = [
        "パスワード再設定",
        "パスワードリセット",
        "認証コード",
        "ワンタイムパスワード",
        "確認コード",
        "ログイン通知",
        "不正ログイン",
        "二段階認証",
        "password reset",
        "reset your password",
        "verification code",
        "one-time password",
        "security alert",
        "two-factor",
        "2fa",
    ];
    noise
        .iter()
        .any(|kw| subject.contains(kw) || lower.contains(kw))
}

fn is_promotional_subject(subject: &str) -> bool {
    let lower = subject.to_ascii_lowercase();
    let promo = [
        "キャンペーン",
        "セール",
        "メルマガ",
        "メールマガジン",
        "ポイント最大",
        "クーポン",
        "おすすめ商品",
        "期間限定",
        "アンケート",
        "特集",
        "newsletter",
        "special offer",
        "promo",
        "% off",
        "％off",
    ];
    promo
        .iter()
        .any(|kw| subject.contains(kw) || lower.contains(kw))
}

fn has_contract_or_billing_subject(subject: &str) -> bool {
    let lower = subject.to_ascii_lowercase();
    let jp_signals = [
        "会員登録",
        "ご登録完了",
        "ご登録ありがとう",
        "本登録完了",
        "新規登録",
        "アカウント開設",
        "アカウント作成",
        "アカウント登録",
        "口座開設",
        "ご契約",
        "契約開始",
        "契約完了",
        "契約更新",
        "入会完了",
        "入会手続き",
        "ご利用開始",
        "利用開始",
        "申込完了",
        "お申し込み完了",
        "お申込み完了",
        "ご請求",
        "請求書",
        "請求金額",
        "請求確定",
        "領収書",
        "領収",
        "ご利用明細",
        "利用明細",
        "明細確定",
        "お支払い",
        "お支払",
        "引き落とし",
        "引落",
        "口座振替",
        "入金",
        "出金",
        "振込",
        "ご注文の確認",
        "ご注文ありがとう",
        "注文確認",
        "購入完了",
        "ご利用のお知らせ",
        "利用速報",
        "約定",
        "定期購入",
        "料金確定",
        "料金のお知らせ",
        "月額料金",
        "年会費",
    ];
    if jp_signals.iter().any(|kw| subject.contains(kw)) {
        return true;
    }
    let en_signals = [
        "welcome to ",
        "registration complete",
        "account created",
        "account has been created",
        "thank you for registering",
        "thanks for signing up",
        "subscription confirmed",
        "your subscription",
        "membership",
        "invoice",
        "receipt",
        "billing statement",
        "payment confirmation",
        "payment received",
        "order confirmation",
        "your order",
        "statement ready",
        "auto-pay",
        "autopay",
    ];
    en_signals.iter().any(|kw| lower.contains(kw))
}

fn derive_service_name_from_headers(
    headers: &ParsedEmailHeaders,
    root_domain: &str,
) -> Option<String> {
    if let Some(known) = infer_known_domain_service_name(&headers.from_domain, &headers.from_raw) {
        return Some(known);
    }
    if let Some(display) = headers.from_display_name.as_deref()
        && let Some(cleaned) = clean_display_name(display)
    {
        return Some(cleaned);
    }
    if let Some(bracketed) = extract_bracketed_subject_name(&headers.subject) {
        return Some(bracketed);
    }
    sanitize_service_name(root_domain)
}

fn clean_display_name(raw: &str) -> Option<String> {
    let mut name = sanitize_service_name(raw)?;
    let strip_suffixes = [
        "カスタマーサポート",
        "サポートセンター",
        "事務局",
        "サポート",
        "お知らせ",
        "配信専用",
        "Customer Support",
        "Support",
        "Billing",
        "Notifications",
        "Notification",
        "No-Reply",
        "No Reply",
        "NoReply",
        "Team",
    ];
    for suffix in strip_suffixes {
        if let Some(prefix) = name.strip_suffix(suffix) {
            let trimmed = prefix.trim_end_matches([' ', '　', '-', '・', '/', '：', ':']);
            if !trimmed.is_empty() {
                name = trimmed.to_owned();
            }
        }
    }
    let lower = name.to_ascii_lowercase();
    let generic_only = [
        "noreply",
        "no-reply",
        "no reply",
        "info",
        "support",
        "billing",
        "notification",
        "notifications",
        "admin",
        "mail",
        "service",
        "customer support",
        "お知らせ",
        "事務局",
        "サポート",
        "配信専用",
        "自動送信",
    ];
    if generic_only.contains(&lower.as_str()) {
        return None;
    }
    sanitize_service_name(&name)
}

fn extract_bracketed_subject_name(subject: &str) -> Option<String> {
    let trimmed = subject.trim();
    let candidate = if let Some(after) = trimmed.strip_prefix('【') {
        after.split_once('】').map(|(inner, _)| inner)
    } else if let Some(after) = trimmed.strip_prefix('[') {
        after.split_once(']').map(|(inner, _)| inner)
    } else {
        None
    }?;
    let cleaned = sanitize_service_name(candidate)?;
    let lower = cleaned.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "重要" | "お知らせ" | "確認" | "通知" | "案内" | "緊急" | "notice" | "important" | "alert"
    ) {
        return None;
    }
    Some(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_headers(
        from_raw: &str,
        from_email: &str,
        from_domain: &str,
        subject: &str,
    ) -> ParsedEmailHeaders {
        let display = crate::email_parse::extract_display_name(from_raw);
        ParsedEmailHeaders {
            mailbox: "INBOX".to_owned(),
            uidvalidity: 1,
            uid: 1,
            message_id: "m1@test".to_owned(),
            from_raw: from_raw.to_owned(),
            from_display_name: display,
            from_email: from_email.to_owned(),
            from_domain: from_domain.to_owned(),
            subject: subject.to_owned(),
            received_at: "2026-05-10T00:00:00Z".to_owned(),
            has_list_unsubscribe: false,
            has_list_id: false,
        }
    }

    #[test]
    fn extracts_root_domain_with_japanese_and_standard_tlds() {
        assert_eq!(
            extract_root_domain("mail.billing.rakuten-card.co.jp").as_deref(),
            Some("rakuten-card.co.jp")
        );
        assert_eq!(
            extract_root_domain("notify.vpass.ne.jp").as_deref(),
            Some("vpass.ne.jp")
        );
        assert_eq!(
            extract_root_domain("no-reply.mail.netflix.com").as_deref(),
            Some("netflix.com")
        );
        assert_eq!(extract_root_domain("127.0.0.1"), None);
        assert_eq!(extract_root_domain("localhost"), None);
        assert_eq!(extract_root_domain("co.jp"), None);
    }

    #[test]
    fn extracts_contract_billing_bank_and_ec_services_deterministically() {
        let reg = mk_headers(
            "\"Example Cloud サポート\" <noreply@mail.example-cloud.jp>",
            "noreply@mail.example-cloud.jp",
            "mail.example-cloud.jp",
            "会員登録完了のお知らせ",
        );
        let c1 = extract_service_candidate_from_headers(&reg).expect("registration candidate");
        assert_eq!(c1.service_name, "Example Cloud");
        assert_eq!(c1.website_url, "https://example-cloud.jp");
        assert_eq!(c1.root_domain, "example-cloud.jp");

        let bank = mk_headers(
            "auじぶん銀行 <info@jibunbank.co.jp>",
            "info@jibunbank.co.jp",
            "jibunbank.co.jp",
            "【auじぶん銀行】口座開設完了のお知らせ",
        );
        let c2 = extract_service_candidate_from_headers(&bank).expect("bank candidate");
        assert_eq!(c2.service_name, "auじぶん銀行");
        assert_eq!(c2.website_url, "https://jibunbank.co.jp");

        let ec = mk_headers(
            "Amazon.co.jp <auto-confirm@amazon.co.jp>",
            "auto-confirm@amazon.co.jp",
            "amazon.co.jp",
            "ご注文の確認",
        );
        let c3 = extract_service_candidate_from_headers(&ec).expect("ec candidate");
        assert_eq!(c3.service_name, "Amazon");
        assert_eq!(c3.website_url, "https://amazon.co.jp");

        let en = mk_headers(
            "No-Reply <noreply@billing.acme.io>",
            "noreply@billing.acme.io",
            "billing.acme.io",
            "[Acme Cloud] Monthly invoice ready",
        );
        let c4 = extract_service_candidate_from_headers(&en).expect("en invoice candidate");
        assert_eq!(c4.service_name, "Acme Cloud");
        assert_eq!(c4.website_url, "https://acme.io");
    }

    #[test]
    fn excludes_personal_mail_esp_relays_mailing_lists_otp_and_promos() {
        let personal = mk_headers(
            "山田太郎 <taro@gmail.com>",
            "taro@gmail.com",
            "gmail.com",
            "領収書送ります",
        );
        assert!(extract_service_candidate_from_headers(&personal).is_none());

        let esp = mk_headers(
            "Promo <bounce@em123.sendgrid.net>",
            "bounce@em123.sendgrid.net",
            "em123.sendgrid.net",
            "会員登録ありがとう",
        );
        assert!(extract_service_candidate_from_headers(&esp).is_none());

        let mut ml = mk_headers(
            "Dev Group <dev@example.org>",
            "dev@example.org",
            "example.org",
            "Invoice discussion",
        );
        ml.has_list_id = true;
        assert!(extract_service_candidate_from_headers(&ml).is_none());

        let reply = mk_headers(
            "Support <support@example.org>",
            "support@example.org",
            "example.org",
            "Re: ご請求書について",
        );
        assert!(extract_service_candidate_from_headers(&reply).is_none());

        let otp = mk_headers(
            "Example <noreply@example.org>",
            "noreply@example.org",
            "example.org",
            "会員登録の認証コード",
        );
        assert!(extract_service_candidate_from_headers(&otp).is_none());

        let mut promo = mk_headers(
            "Shop <news@shop.example.jp>",
            "news@shop.example.jp",
            "shop.example.jp",
            "会員登録でクーポン！期間限定セール",
        );
        promo.has_list_unsubscribe = true;
        assert!(extract_service_candidate_from_headers(&promo).is_none());
    }
}
