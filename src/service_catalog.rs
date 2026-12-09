//! Pure service categorization, bulk reclassification planning, Vaultwarden major-service
//! backfill selection, and `money-ledger` financial account candidate reconciliation.

use std::collections::HashSet;

use rmcp::schemars;
use serde::{Deserialize, Serialize};

use crate::{
    domain::{MoneyLedgerAccount, normalize_service_origin, sanitize_service_name},
    email_classifier::domain_matches,
    gmail_service_audit::{extract_root_domain, is_excluded_domain},
};

/// Wire-compatible category enum matching `service-ledger`'s 11 categories.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ServiceCategory {
    Bank,
    Securities,
    CreditCard,
    Payment,
    Insurance,
    Utility,
    Government,
    Shopping,
    Dev,
    Web,
    #[default]
    Other,
}

impl ServiceCategory {
    pub const ALL: [Self; 11] = [
        Self::Bank,
        Self::Securities,
        Self::CreditCard,
        Self::Payment,
        Self::Insurance,
        Self::Utility,
        Self::Government,
        Self::Shopping,
        Self::Dev,
        Self::Web,
        Self::Other,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bank => "bank",
            Self::Securities => "securities",
            Self::CreditCard => "credit_card",
            Self::Payment => "payment",
            Self::Insurance => "insurance",
            Self::Utility => "utility",
            Self::Government => "government",
            Self::Shopping => "shopping",
            Self::Dev => "dev",
            Self::Web => "web",
            Self::Other => "other",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        Self::ALL.into_iter().find(|c| c.as_str() == trimmed)
    }

    /// Returns true when the category corresponds to a `money-ledger` financial account kind
    /// (`bank`, `securities`, or `credit_card`).
    #[must_use]
    pub const fn is_financial_account(self) -> bool {
        matches!(self, Self::Bank | Self::Securities | Self::CreditCard)
    }

    /// Stable sort key for listing financial account candidates (`bank` -> `securities` -> `credit_card`).
    #[must_use]
    const fn financial_sort_rank(self) -> u8 {
        match self {
            Self::Bank => 0,
            Self::Securities => 1,
            Self::CreditCard => 2,
            _ => 9,
        }
    }
}

// ---- Downstream DTOs for `service-ledger` ----

fn default_other_category() -> String {
    ServiceCategory::Other.as_str().to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceLedgerVaultLink {
    pub cipher_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub uris: Vec<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceLedgerRecord {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub website_url: Option<String>,
    #[serde(default)]
    pub address_change_url: Option<String>,
    #[serde(default)]
    pub change_method: String,
    #[serde(default)]
    pub address_status: String,
    #[serde(default = "default_other_category")]
    pub category: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub vault_links: Vec<ServiceLedgerVaultLink>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceLedgerVaultItem {
    pub cipher_id: String,
    pub name: String,
    #[serde(default)]
    pub uris: Vec<String>,
    #[serde(default)]
    pub url: String,
}

// ---- Domain catalog tables ----

const UNAMBIGUOUS_BANK_DOMAINS: &[&str] = &[
    "jibunbank.co.jp",
    "rakuten-bank.co.jp",
    "netbk.co.jp",
    "smbc.co.jp",
    "bk.mufg.jp",
    "mizuhobank.co.jp",
    "sonybank.jp",
    "paypay-bank.co.jp",
    "japannetbank.co.jp",
    "aeonbank.co.jp",
    "jp-bank.japanpost.jp",
    "sbishinseibank.co.jp",
    "shinseibank.com",
    "resonabank.co.jp",
    "resona-gr.co.jp",
    "saitamaresona.co.jp",
    "sevenbank.co.jp",
    "lawsonbank.jp",
    "gmo-aozora.com",
    "aozorabank.co.jp",
    "smtb.jp",
    "tr.mufg.jp",
    "boy.co.jp",
    "chibabank.co.jp",
    "fukuokabank.co.jp",
    "minna-no-ginko.com",
    "ui-bank.co.jp",
    "daiwa-next.jp",
    "orixbank.co.jp",
    "prestia.jp",
    "smbctb.co.jp",
    "surugabank.co.jp",
    "shizuokabank.co.jp",
    "hokuyobank.co.jp",
    "kyotobank.co.jp",
    "jabank.org",
];

const UNAMBIGUOUS_SECURITIES_DOMAINS: &[&str] = &[
    "sbisec.co.jp",
    "rakuten-sec.co.jp",
    "monex.co.jp",
    "kabu.com",
    "kabu.co.jp",
    "marusan-sec.co.jp",
    "03trade.com",
    "nomura.co.jp",
    "daiwa.jp",
    "daiwa.co.jp",
    "smbcnikko.co.jp",
    "sc.mufg.jp",
    "mizuho-sc.com",
    "matsui.co.jp",
    "click-sec.com",
    "okasan-online.co.jp",
    "okasan.co.jp",
    "wealthnavi.com",
    "moomoo.com",
    "interactivebrokers.com",
    "interactivebrokers.co.jp",
    "paypay-sec.co.jp",
    "line-sec.co.jp",
    "connect-sec.co.jp",
    "tsumiki-sec.com",
];

const UNAMBIGUOUS_CREDIT_CARD_DOMAINS: &[&str] = &[
    "vpass.ne.jp",
    "smbc-card.com",
    "rakuten-card.co.jp",
    "jcb.co.jp",
    "eposcard.co.jp",
    "americanexpress.com",
    "aexp.com",
    "saisoncard.co.jp",
    "saisonid.com",
    "a-q-f.com",
    "d-card.jp",
    "dccard.co.jp",
    "cr.mufg.jp",
    "mufgcard.com",
    "nicos.co.jp",
    "aeoncredit.co.jp",
    "aeonsquare.net",
    "paypay-card.co.jp",
    "viewcard.co.jp",
    "viewsnet.jp",
    "orico.co.jp",
    "jaccs.co.jp",
    "lifecard.co.jp",
    "cedyna.co.jp",
    "smbc-fs.co.jp",
    "uc-card.co.jp",
    "uccard.co.jp",
    "diners.co.jp",
    "ts3card.com",
    "kddi-fs.com",
    "aplus.co.jp",
    "pocketcard.co.jp",
    "recruit-card.jp",
];

const UNAMBIGUOUS_PAYMENT_DOMAINS: &[&str] = &[
    "paypay.ne.jp",
    "paypay.jp",
    "paypal.com",
    "wise.com",
    "revolut.com",
    "kyash.co",
    "vandle.jp",
    "b43.jp",
    "mobilesuica.com",
    "suica.jp",
    "pasmo.co.jp",
    "mobile.pasmo.jp",
    "id-credit.com",
    "quicpay.jp",
    "edy.rakuten.co.jp",
    "pay.rakuten.co.jp",
    "aupay.auone.jp",
    "wallet.auone.jp",
    "dpayment.docomo.ne.jp",
    "payment.smt.docomo.ne.jp",
    "merpay.com",
    "waon.net",
    "nanaco-net.jp",
    "smile-etc.jp",
    "etc-meisai.jp",
    "go-etc.jp",
    "pitapa.com",
    "pokepay.jp",
    "bitcash.co.jp",
];

const UNAMBIGUOUS_INSURANCE_DOMAINS: &[&str] = &[
    "lifenet-seimei.co.jp",
    "sbi-sonpo.co.jp",
    "sbisonpo.co.jp",
    "sonysonpo.co.jp",
    "sonylife.co.jp",
    "tokiomarine-nichido.co.jp",
    "tmnf.jp",
    "taiyo-seimei.co.jp",
    "sompo-japan.co.jp",
    "ms-ins.com",
    "aioinissaydowa.co.jp",
    "nissay.co.jp",
    "dai-ichi-life.co.jp",
    "meijiyasuda.co.jp",
    "sumitomolife.co.jp",
    "aflac.co.jp",
    "metlife.co.jp",
    "axa.co.jp",
    "axa-direct.co.jp",
    "orixlife.co.jp",
    "zurich.co.jp",
    "ins-saison.co.jp",
    "e-design.net",
    "rakuten-life.co.jp",
    "rakuten-sonpo.co.jp",
    "jp-life.japanpost.jp",
    "kyosai-cc.or.jp",
    "zenrosai.coop",
    "kokumin-kyosai.coop",
    "tomin-kyosai.or.jp",
    "medicarelife.com",
    "fwdlife.co.jp",
];

const UNAMBIGUOUS_UTILITY_DOMAINS: &[&str] = &[
    "tepco.co.jp",
    "tokyo-gas.co.jp",
    "kepco.co.jp",
    "osakagas.co.jp",
    "chuden.co.jp",
    "tohogas.co.jp",
    "tohoku-epco.co.jp",
    "kyuden.co.jp",
    "hepco.co.jp",
    "energia.co.jp",
    "yonden.co.jp",
    "rikuden.co.jp",
    "okiden.co.jp",
    "symenergy.co.jp",
    "symenergy.net",
    "octopusenergy.co.jp",
    "looop-denki.com",
    "eneos-denki.jp",
    "ouchi-eneos.jp",
    "eneos.co.jp",
    "tabal.jp",
    "ruum.me",
    "cded.jp",
    "lemon-gas.co.jp",
    "nichigas.co.jp",
    "saibugas.co.jp",
    "elpio.jp",
    "htb-energy.co.jp",
    "energy.rakuten.co.jp",
    "ntt.com",
    "ntt-east.co.jp",
    "ntt-west.co.jp",
    "ahamo.com",
    "povo.jp",
    "uqwimax.jp",
    "ymobile.jp",
    "linemo.jp",
    "mobile.rakuten.co.jp",
    "iijmio.jp",
    "iij.ad.jp",
    "mineo.jp",
    "nuro.jp",
    "en-hikari.jp",
    "gmobb.jp",
    "bbiq.jp",
    "eo.jp",
    "jcom.co.jp",
    "itscom.co.jp",
    "starlink.com",
    "nhk.or.jp",
    "nhk-cs.jp",
    "so-net.ne.jp",
    "biglobe.ne.jp",
    "nifty.com",
    "ocn.ne.jp",
    "plala.or.jp",
    "asahi-net.or.jp",
];

const UNAMBIGUOUS_GOVERNMENT_DOMAINS: &[&str] = &[
    "e-tenkyo.post.japanpost.jp",
    "myna.go.jp",
    "nta.go.jp",
    "nenkin.go.jp",
    "e-gov.go.jp",
];

const UNAMBIGUOUS_DEV_DOMAINS: &[&str] = &[
    "github.com",
    "gitlab.com",
    "bitbucket.org",
    "cloudflare.com",
    "aws.amazon.com",
    "cloud.google.com",
    "firebase.google.com",
    "azure.com",
    "vercel.com",
    "netlify.com",
    "fly.io",
    "render.com",
    "railway.app",
    "heroku.com",
    "supabase.com",
    "neon.tech",
    "planetscale.com",
    "upstash.com",
    "turso.tech",
    "digitalocean.com",
    "linode.com",
    "vultr.com",
    "hetzner.com",
    "hetzner.de",
    "ovh.com",
    "scaleway.com",
    "sakura.ad.jp",
    "sakura.ne.jp",
    "conoha.jp",
    "xserver.ne.jp",
    "lolipop.jp",
    "onamae.com",
    "muumuu-domain.com",
    "value-domain.com",
    "namecheap.com",
    "porkbun.com",
    "gandi.net",
    "docker.com",
    "npmjs.com",
    "crates.io",
    "pypi.org",
    "rubygems.org",
    "openai.com",
    "anthropic.com",
    "claude.ai",
    "x.ai",
    "mistral.ai",
    "groq.com",
    "huggingface.co",
    "replicate.com",
    "openrouter.ai",
    "cursor.com",
    "cursor.sh",
    "perplexity.ai",
    "tailscale.com",
    "ngrok.com",
    "zerotier.com",
    "sentry.io",
    "datadoghq.com",
    "grafana.com",
    "newrelic.com",
    "pagerduty.com",
    "linear.app",
    "atlassian.com",
    "figma.com",
    "jetbrains.com",
    "twilio.com",
    "resend.com",
    "algolia.com",
    "1password.com",
    "bitwarden.com",
    "qiita.com",
    "zenn.dev",
];

const UNAMBIGUOUS_SHOPPING_DOMAINS: &[&str] = &[
    "yodobashi.com",
    "biccamera.com",
    "mercari.com",
    "mercari.jp",
    "shopping.yahoo.co.jp",
    "auctions.yahoo.co.jp",
    "lohaco.yahoo.co.jp",
    "zozo.jp",
    "uniqlo.com",
    "gu-global.com",
    "muji.com",
    "muji.net",
    "nitori-net.jp",
    "ikea.com",
    "monotaro.com",
    "askul.co.jp",
    "kakaku.com",
    "qoo10.jp",
    "aliexpress.com",
    "aliexpress.us",
    "temu.com",
    "shein.com",
    "ebay.com",
    "booth.pm",
    "dlsite.com",
    "melonbooks.co.jp",
    "toranoana.jp",
    "animate-onlineshop.jp",
    "amiami.jp",
    "suruga-ya.jp",
    "mandarake.co.jp",
    "steampowered.com",
    "nintendo.co.jp",
    "nintendo.com",
    "playstation.com",
    "ubereats.com",
    "demae-can.com",
    "wolt.com",
    "kuronekoyamato.co.jp",
    "sagawa-exp.co.jp",
    "furusato-tax.jp",
    "satofull.jp",
    "furunavi.jp",
    "costco.co.jp",
    "aeonshop.com",
    "oisix.com",
    "coopdeli.jp",
    "bookwalker.jp",
    "honto.jp",
    "kinokuniya.co.jp",
    "7net.omni7.jp",
    "bambulab.com",
    "prusa3d.com",
    "digikey.com",
    "digikey.jp",
    "mouser.com",
    "mouser.jp",
    "akizukidenshi.com",
    "switch-science.com",
    "sengoku.co.jp",
    "marutsu.co.jp",
    "lcsc.com",
    "jlcpcb.com",
    "pcbway.com",
    "lenovo.com",
    "dell.com",
];

const UNAMBIGUOUS_WEB_DOMAINS: &[&str] = &[
    "youtube.com",
    "icloud.com",
    "microsoft.com",
    "office.com",
    "x.com",
    "twitter.com",
    "bsky.app",
    "instagram.com",
    "facebook.com",
    "threads.net",
    "tiktok.com",
    "reddit.com",
    "discord.com",
    "slack.com",
    "line.me",
    "zoom.us",
    "telegram.org",
    "netflix.com",
    "spotify.com",
    "hulu.jp",
    "unext.jp",
    "abema.tv",
    "nicovideo.jp",
    "dwango.jp",
    "twitch.tv",
    "disneyplus.com",
    "dazn.com",
    "crunchyroll.com",
    "danime.docomo.ne.jp",
    "primevideo.com",
    "notion.so",
    "dropbox.com",
    "box.com",
    "evernote.com",
    "todoist.com",
    "miro.com",
    "canva.com",
    "adobe.com",
    "note.com",
    "hatena.ne.jp",
    "pixiv.net",
    "fanbox.cc",
    "fantia.jp",
    "patreon.com",
    "skeb.jp",
    "booking.com",
    "expedia.co.jp",
    "agoda.com",
    "airbnb.com",
    "jalan.net",
    "travel.rakuten.co.jp",
    "ikyu.com",
    "ana.co.jp",
    "jal.co.jp",
    "jreast.co.jp",
    "smart-ex.jp",
    "ekinet.com",
    "hotpepper.jp",
    "tabelog.com",
    "gurunavi.com",
    "recruit.co.jp",
    "hapitas.jp",
    "moppy.jp",
    "pointi.jp",
    "ponta.jp",
    "dpoint.docomo.ne.jp",
    "tsite.jp",
    "vpoint.jp",
    "proton.me",
    "protonmail.com",
    "fastmail.com",
    "connpass.com",
    "peatix.com",
];

/// Conglomerate root domains that host multiple verticals; resolved after checking name keywords.
const CONGLOMERATE_FALLBACK_DOMAINS: &[(&str, ServiceCategory)] = &[
    ("amazon.co.jp", ServiceCategory::Shopping),
    ("amazon.com", ServiceCategory::Shopping),
    ("rakuten.co.jp", ServiceCategory::Shopping),
    ("dmm.com", ServiceCategory::Shopping),
    ("dmm.co.jp", ServiceCategory::Shopping),
    ("docomo.ne.jp", ServiceCategory::Utility),
    ("kddi.com", ServiceCategory::Utility),
    ("au.com", ServiceCategory::Utility),
    ("softbank.jp", ServiceCategory::Utility),
    ("google.com", ServiceCategory::Web),
    ("apple.com", ServiceCategory::Web),
    ("yahoo.co.jp", ServiceCategory::Web),
    ("yahoo.com", ServiceCategory::Web),
    ("post.japanpost.jp", ServiceCategory::Web),
];

/// Canonical Japanese/brand names for domains frequently seen in Gmail/Vaultwarden.
const CANONICAL_DOMAIN_NAMES: &[(&str, &str)] = &[
    ("aeonbank.co.jp", "イオン銀行"),
    ("kabu.com", "三菱UFJ eスマート証券"),
    ("kabu.co.jp", "三菱UFJ eスマート証券"),
    ("marusan-sec.co.jp", "丸三証券"),
    ("03trade.com", "丸三証券"),
    ("dccard.co.jp", "DCカード"),
    ("cr.mufg.jp", "三菱UFJニコス"),
    ("symenergy.co.jp", "シン・エナジー"),
    ("symenergy.net", "シン・エナジー"),
    ("tabal.jp", "NTTファイナンス Tabal"),
    ("eneos-denki.jp", "ENEOSでんき"),
    ("ouchi-eneos.jp", "ENEOSでんき"),
    ("ruum.me", "ガスパル"),
    ("smile-etc.jp", "ETCマイレージ"),
    ("etc-meisai.jp", "ETC利用照会サービス"),
    ("pitapa.com", "PiTaPa倶楽部"),
    ("pokepay.jp", "Pokepay"),
    ("bitcash.co.jp", "ビットキャッシュメンバーズ"),
    ("jp-bank.japanpost.jp", "ゆうちょ銀行"),
    ("sbishinseibank.co.jp", "SBI新生銀行"),
    ("shinseibank.com", "SBI新生銀行"),
    ("resonabank.co.jp", "りそな銀行"),
    ("sevenbank.co.jp", "セブン銀行"),
    ("lawsonbank.jp", "ローソン銀行"),
    ("gmo-aozora.com", "GMOあおぞらネット銀行"),
    ("paypay-card.co.jp", "PayPayカード"),
    ("saisoncard.co.jp", "セゾンカード"),
    ("saisonid.com", "セゾンカード"),
    ("recruit-card.jp", "リクルートカード"),
    ("aeoncredit.co.jp", "イオンカード"),
    ("aeonsquare.net", "イオンスクエアメンバー"),
    ("sbi-sonpo.co.jp", "SBI損保"),
    ("sbisonpo.co.jp", "SBI損保"),
    ("tokiomarine-nichido.co.jp", "東京海上日動"),
    ("tmnf.jp", "東京海上日動"),
    ("taiyo-seimei.co.jp", "太陽生命"),
    ("viewcard.co.jp", "ビューカード"),
    ("viewsnet.jp", "ビューカード"),
    ("orico.co.jp", "オリコカード"),
    ("jaccs.co.jp", "ジャックスカード"),
    ("kddi-fs.com", "au PAY カード"),
    ("octopusenergy.co.jp", "オクトパスエナジー"),
    ("looop-denki.com", "Looopでんき"),
    ("osakagas.co.jp", "大阪ガス"),
    ("chuden.co.jp", "中部電力"),
    ("tohogas.co.jp", "東邦ガス"),
    ("iijmio.jp", "IIJmio"),
    ("mineo.jp", "mineo"),
    ("nuro.jp", "NURO光"),
    ("povo.jp", "povo"),
    ("ahamo.com", "ahamo"),
    ("linemo.jp", "LINEMO"),
    ("ymobile.jp", "Y!mobile"),
    ("nhk.or.jp", "NHK"),
    ("nhk-cs.jp", "NHK"),
];

/// Extracts a lowercased hostname without `www.` from either an `http(s)` URL or bare domain.
#[must_use]
pub fn extract_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host_part = if let Some((_, rest)) = trimmed.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        if authority.starts_with('[') {
            return None;
        }
        authority.split(':').next().unwrap_or_default()
    } else {
        let authority = trimmed.split(['/', '?', '#']).next().unwrap_or_default();
        if authority.contains('@') || authority.contains(' ') {
            return None;
        }
        authority.split(':').next().unwrap_or_default()
    };
    let lower = host_part.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() || !lower.contains('.') {
        return None;
    }
    Some(lower.strip_prefix("www.").unwrap_or(&lower).to_owned())
}

/// Returns a canonical brand name for known financial/infrastructure domains outside `email_classifier`'s core set.
#[must_use]
pub fn canonical_name_for_domain(domain: &str) -> Option<&'static str> {
    let host = extract_host(domain)?;
    CANONICAL_DOMAIN_NAMES
        .iter()
        .find(|(d, _)| domain_matches(&host, &[*d]))
        .map(|(_, name)| *name)
}

/// Infers the `service-ledger` category purely from service name, optional website URL,
/// optional sender/host domain, and optional local-only context (email classification kind,
/// subject, or Shoebox document metadata). Never mutates or returns any context text.
#[must_use]
pub fn infer_service_category(
    name: &str,
    website_url: Option<&str>,
    domain: Option<&str>,
    context: Option<&str>,
) -> ServiceCategory {
    let host = domain
        .and_then(extract_host)
        .or_else(|| website_url.and_then(extract_host));

    // 1. Unambiguous domain / TLD match (highest precision).
    if let Some(ref h) = host
        && let Some(cat) = classify_unambiguous_domain(h)
    {
        return cat;
    }

    // 2. Service name keyword match (disambiguates conglomerates and covers URL-less Shoebox docs).
    if let Some(cat) = classify_by_name(name) {
        return cat;
    }

    // 3. Conglomerate fallback domain (e.g. amazon.co.jp -> shopping, google.com -> web).
    if let Some(ref h) = host
        && let Some(cat) = classify_conglomerate_domain(h)
    {
        return cat;
    }

    // 4. Local context hint fallback (email classification kind, subject, Shoebox doc metadata).
    if let Some(ctx) = context
        && let Some(cat) = classify_by_context(ctx)
    {
        return cat;
    }

    ServiceCategory::Other
}

fn classify_unambiguous_domain(host: &str) -> Option<ServiceCategory> {
    if is_government_domain(host) || domain_matches(host, UNAMBIGUOUS_GOVERNMENT_DOMAINS) {
        return Some(ServiceCategory::Government);
    }
    if domain_matches(host, UNAMBIGUOUS_BANK_DOMAINS) {
        return Some(ServiceCategory::Bank);
    }
    if domain_matches(host, UNAMBIGUOUS_SECURITIES_DOMAINS) {
        return Some(ServiceCategory::Securities);
    }
    if domain_matches(host, UNAMBIGUOUS_CREDIT_CARD_DOMAINS) {
        return Some(ServiceCategory::CreditCard);
    }
    if domain_matches(host, UNAMBIGUOUS_PAYMENT_DOMAINS) {
        return Some(ServiceCategory::Payment);
    }
    if domain_matches(host, UNAMBIGUOUS_INSURANCE_DOMAINS) {
        return Some(ServiceCategory::Insurance);
    }
    if domain_matches(host, UNAMBIGUOUS_UTILITY_DOMAINS) {
        return Some(ServiceCategory::Utility);
    }
    if domain_matches(host, UNAMBIGUOUS_DEV_DOMAINS) {
        return Some(ServiceCategory::Dev);
    }
    if domain_matches(host, UNAMBIGUOUS_SHOPPING_DOMAINS) {
        return Some(ServiceCategory::Shopping);
    }
    if domain_matches(host, UNAMBIGUOUS_WEB_DOMAINS) {
        return Some(ServiceCategory::Web);
    }
    None
}

fn classify_conglomerate_domain(host: &str) -> Option<ServiceCategory> {
    CONGLOMERATE_FALLBACK_DOMAINS
        .iter()
        .find(|(d, _)| domain_matches(host, &[*d]))
        .map(|(_, cat)| *cat)
}

fn has_domain_tld(host: &str, tld: &str) -> bool {
    host.rsplit('.')
        .next()
        .is_some_and(|part| part.eq_ignore_ascii_case(tld))
}

fn is_government_domain(host: &str) -> bool {
    host.ends_with(".go.jp") || host.ends_with(".lg.jp") || has_domain_tld(host, "gov")
}

/// Converts ASCII full-width alphanumerics/spaces into half-width lowercase for robust matching.
#[must_use]
pub(crate) fn normalize_ascii_folding(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let mapped = match ch {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(ch) - 0xFEE0).unwrap_or(ch),
            '\u{3000}' => ' ',
            other => other,
        };
        for lc in mapped.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn contains_ascii_word(haystack: &str, word: &str) -> bool {
    for (idx, _) in haystack.match_indices(word) {
        let before_ok = haystack[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let after_ok = haystack[idx + word.len()..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

const NAME_GOVERNMENT_KEYWORDS: &[&str] = &[
    "マイナンバー",
    "マイナポータル",
    "市役所",
    "区役所",
    "町役場",
    "村役場",
    "市区町村",
    "国税庁",
    "税務署",
    "住民税",
    "固定資産税",
    "自動車税",
    "日本年金機構",
    "年金事務所",
    "ねんきんネット",
    "国民健康保険",
    "ハローワーク",
    "法務局",
    "デジタル庁",
    "総務省",
    "厚生労働省",
    "e-tax",
    "eltax",
    "e転居",
];

const NAME_SECURITIES_KEYWORDS: &[&str] = &[
    "証券",
    "カブコム",
    "eスマート証券",
    "ウェルスナビ",
    "wealthnavi",
    "マルサントレード",
    "moomoo",
    "interactive brokers",
    "securities",
    "brokerage",
];

const NAME_BANK_KEYWORDS: &[&str] = &[
    "銀行",
    "信用金庫",
    "信金",
    "信用組合",
    "労働金庫",
    "ろうきん",
    "jaバンク",
    "ゆうちょ",
    "プレスティア",
    "prestia",
];

const NAME_NON_CREDIT_CARD_KEYWORDS: &[&str] = &[
    "バンドルカード",
    "キャッシュカード",
    "ポイントカード",
    "図書カード",
    "ギフトカード",
    "プリペイドカード",
    "デビットカード",
    "クオカード",
    "quoカード",
    "マイナンバーカード",
];

const NAME_CREDIT_CARD_KEYWORDS: &[&str] = &[
    "クレジットカード",
    "vpass",
    "三井住友カード",
    "楽天カード",
    "jcbカード",
    "myjcb",
    "エポスカード",
    "セゾンカード",
    "dカード",
    "dcカード",
    "三菱ufjニコス",
    "ニコス",
    "イオンカード",
    "paypayカード",
    "au pay カード",
    "ビューカード",
    "オリコ",
    "ジャックス",
    "ライフカード",
    "セディナ",
    "ucカード",
    "ダイナース",
    "アメックス",
    "american express",
    "ts cubic",
    "credit card",
];

const NAME_INSURANCE_KEYWORDS: &[&str] = &[
    "生命",
    "損保",
    "損害保険",
    "火災保険",
    "自動車保険",
    "医療保険",
    "生命保険",
    "共済",
    "アフラック",
    "メットライフ",
    "アクサ",
    "チューリッヒ",
    "insurance",
];

const NAME_PAYMENT_KEYWORDS: &[&str] = &[
    "paypay",
    "paypal",
    "wise",
    "revolut",
    "kyash",
    "バンドルカード",
    "楽天ペイ",
    "楽天edy",
    "au pay",
    "d払い",
    "メルペイ",
    "merpay",
    "suica",
    "pasmo",
    "icoca",
    "waon",
    "nanaco",
    "quicpay",
    "etcマイレージ",
    "etc利用照会",
    "電子マネー",
];

const NAME_UTILITY_KEYWORDS: &[&str] = &[
    "電力",
    "でんき",
    "シン・エナジー",
    "シンエナジー",
    "オクトパスエナジー",
    "エナジー",
    "ガス",
    "水道局",
    "水道料金",
    "光回線",
    "nuro光",
    "モバイル",
    "nhk",
    "nttドコモ",
    "nttコミュニケーションズ",
    "ntt東日本",
    "ntt西日本",
    "kddi",
    "ソフトバンク",
    "softbank",
    "ワイモバイル",
    "ymobile",
    "povo",
    "ahamo",
    "linemo",
    "iijmio",
    "mineo",
    "uqwimax",
    "starlink",
];

const NAME_DEV_KEYWORDS: &[&str] = &[
    "github",
    "gitlab",
    "bitbucket",
    "cloudflare",
    "amazon web services",
    "google cloud",
    "azure",
    "vercel",
    "netlify",
    "supabase",
    "docker",
    "openai",
    "anthropic",
    "claude",
    "jetbrains",
    "figma",
    "sentry",
    "datadog",
    "tailscale",
    "さくらインターネット",
    "お名前.com",
    "エックスサーバー",
    "ロリポップ",
    "conoha",
    "vultr",
    "hetzner",
    "digitalocean",
    "linode",
    "heroku",
    "bitwarden",
    "1password",
    "クラウド",
    "サーバー",
    "ホスティング",
];

const NAME_SHOPPING_KEYWORDS: &[&str] = &[
    "amazon",
    "アマゾン",
    "楽天市場",
    "楽天ブックス",
    "ヨドバシ",
    "ビックカメラ",
    "メルカリ",
    "zozo",
    "ゾゾ",
    "ユニクロ",
    "無印良品",
    "ニトリ",
    "モノタロウ",
    "アスクル",
    "ふるさと納税",
    "さとふる",
    "ふるなび",
    "ヤマト運輸",
    "佐川急便",
    "steam",
    "nintendo",
    "playstation",
    "コストコ",
    "通販",
    "オンラインショップ",
    "ネットスーパー",
];

const NAME_WEB_KEYWORDS: &[&str] = &[
    "google",
    "youtube",
    "apple",
    "icloud",
    "microsoft",
    "yahoo",
    "netflix",
    "spotify",
    "hulu",
    "u-next",
    "abema",
    "ニコニコ",
    "discord",
    "slack",
    "zoom",
    "notion",
    "dropbox",
    "adobe",
    "pixiv",
    "はてな",
    "じゃらん",
    "一休",
    "食べログ",
    "ホットペッパー",
    "リクルート",
    "ハピタス",
    "モッピー",
    "ponta",
    "dポイント",
    "vポイント",
    "えきねっと",
    "スマートex",
    "airbnb",
    "booking.com",
];

fn classify_by_name(name: &str) -> Option<ServiceCategory> {
    let norm = normalize_ascii_folding(name.trim());
    if norm.is_empty() {
        return None;
    }
    classify_financial_or_public_by_name(&norm).or_else(|| classify_general_by_name(&norm))
}

fn classify_financial_or_public_by_name(norm: &str) -> Option<ServiceCategory> {
    if contains_any(norm, NAME_GOVERNMENT_KEYWORDS) {
        return Some(ServiceCategory::Government);
    }
    if contains_any(norm, NAME_SECURITIES_KEYWORDS) {
        return Some(ServiceCategory::Securities);
    }
    let is_non_bank = contains_any(norm, &["softbank", "powerbank", "databank"]);
    if !is_non_bank && (contains_any(norm, NAME_BANK_KEYWORDS) || contains_ascii_word(norm, "bank"))
    {
        return Some(ServiceCategory::Bank);
    }
    let is_non_credit_card = contains_any(norm, NAME_NON_CREDIT_CARD_KEYWORDS);
    if !is_non_credit_card
        && (contains_any(norm, NAME_CREDIT_CARD_KEYWORDS)
            || contains_ascii_word(norm, "amex")
            || norm.ends_with("カード"))
    {
        return Some(ServiceCategory::CreditCard);
    }
    if contains_any(norm, NAME_INSURANCE_KEYWORDS) {
        return Some(ServiceCategory::Insurance);
    }
    if contains_any(norm, NAME_PAYMENT_KEYWORDS) {
        return Some(ServiceCategory::Payment);
    }
    None
}

fn classify_general_by_name(norm: &str) -> Option<ServiceCategory> {
    if contains_any(norm, NAME_UTILITY_KEYWORDS)
        || contains_ascii_word(norm, "docomo")
        || contains_ascii_word(norm, "telecom")
    {
        return Some(ServiceCategory::Utility);
    }
    if contains_any(norm, NAME_DEV_KEYWORDS)
        || contains_ascii_word(norm, "aws")
        || contains_ascii_word(norm, "gcp")
        || contains_ascii_word(norm, "cloud")
        || contains_ascii_word(norm, "vps")
    {
        return Some(ServiceCategory::Dev);
    }
    if contains_any(norm, NAME_SHOPPING_KEYWORDS) {
        return Some(ServiceCategory::Shopping);
    }
    if contains_any(norm, NAME_WEB_KEYWORDS) {
        return Some(ServiceCategory::Web);
    }
    None
}

fn classify_by_context(context: &str) -> Option<ServiceCategory> {
    let norm = normalize_ascii_folding(context.trim());
    if norm.is_empty() {
        return None;
    }
    if norm == "bank_movement"
        || contains_any(&norm, &["bank_movement", "普通預金", "口座番号", "銀行"])
    {
        return Some(ServiceCategory::Bank);
    }
    if norm == "securities_trade"
        || contains_any(
            &norm,
            &["securities_trade", "投資信託", "証券口座", "約定", "nisa"],
        )
    {
        return Some(ServiceCategory::Securities);
    }
    if norm == "card_spend_alert"
        || contains_any(
            &norm,
            &["card_spend_alert", "クレジットカード", "カード利用"],
        )
    {
        return Some(ServiceCategory::CreditCard);
    }
    if norm == "ec_order_receipt" || contains_any(&norm, &["ec_order_receipt"]) {
        return Some(ServiceCategory::Shopping);
    }
    if contains_any(
        &norm,
        &["doc_type:utility", "電気料金", "ガス料金", "水道料金"],
    ) {
        return Some(ServiceCategory::Utility);
    }
    if contains_any(
        &norm,
        &["doc_type:insurance", "保険証券", "生命保険", "損害保険"],
    ) {
        return Some(ServiceCategory::Insurance);
    }
    if contains_any(
        &norm,
        &[
            "doc_type:tax",
            "doc_type:government",
            "納税通知",
            "確定申告",
        ],
    ) {
        return Some(ServiceCategory::Government);
    }
    None
}

// ---- Bulk reclassification planning ----

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceReclassifyPlan {
    pub service_id: i64,
    pub service_name: String,
    pub from_category: String,
    pub to_category: ServiceCategory,
}

fn primary_service_url(svc: &ServiceLedgerRecord) -> Option<&str> {
    svc.website_url.as_deref().or_else(|| {
        svc.vault_links
            .iter()
            .flat_map(|link| link.uris.iter())
            .map(String::as_str)
            .find(|u| extract_host(u).is_some())
    })
}

/// Plans idempotent category updates for existing `service-ledger` records currently classified as `other`.
/// Already-classified records (`category != "other"`) are never overwritten.
#[must_use]
pub fn plan_service_reclassifications(
    services: &[ServiceLedgerRecord],
) -> Vec<ServiceReclassifyPlan> {
    let mut plans = Vec::new();
    for svc in services {
        let current = ServiceCategory::parse(&svc.category).unwrap_or(ServiceCategory::Other);
        if current != ServiceCategory::Other {
            continue;
        }
        let fallback_url = primary_service_url(svc);
        let inferred = infer_service_category(&svc.name, fallback_url, None, None);
        if inferred != ServiceCategory::Other {
            plans.push(ServiceReclassifyPlan {
                service_id: svc.id,
                service_name: svc.name.clone(),
                from_category: current.as_str().to_owned(),
                to_category: inferred,
            });
        }
    }
    plans
}

// ---- Vaultwarden unlinked major service backfill planning ----

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultBackfillPlan {
    pub cipher_id: String,
    pub service_name: String,
    pub website_url: Option<String>,
    pub category: ServiceCategory,
    pub source: String,
}

fn is_private_or_internal_host(host: &str) -> bool {
    if host == "localhost"
        || has_domain_tld(host, "local")
        || has_domain_tld(host, "lan")
        || has_domain_tld(host, "internal")
        || host.ends_with(".home.arpa")
        || host.ends_with(".ts.net")
        || host.starts_with("127.")
        || host.starts_with("10.")
        || host.starts_with("192.168.")
        || host.starts_with("169.254.")
    {
        return true;
    }
    if let Some(rest) = host.strip_prefix("172.")
        && let Some((second, _)) = rest.split_once('.')
        && let Ok(octet) = second.parse::<u8>()
        && (16..=31).contains(&octet)
    {
        return true;
    }
    false
}

fn vault_item_matches_existing(
    existing: &[ServiceLedgerRecord],
    clean_name: &str,
    canonical_name: Option<&str>,
    root_domain: Option<&str>,
    website_url: Option<&str>,
    category: ServiceCategory,
) -> bool {
    let target_name_lower = clean_name.trim().to_lowercase();
    let target_canonical_lower = canonical_name.map(|n| n.trim().to_lowercase());
    let target_canonical_norm = canonical_name.map(normalize_entity_key);
    let target_norm = normalize_entity_key(clean_name);
    let target_inst_key = canonical_institution_key(clean_name, website_url, category);

    for svc in existing {
        let existing_lower = svc.name.trim().to_lowercase();
        if existing_lower == target_name_lower {
            return true;
        }
        if target_canonical_lower
            .as_deref()
            .is_some_and(|c| existing_lower == c)
        {
            return true;
        }
        let existing_norm = normalize_entity_key(&svc.name);
        if !target_norm.is_empty() && existing_norm == target_norm {
            return true;
        }
        if let Some(ref tcn) = target_canonical_norm
            && !tcn.is_empty()
            && existing_norm == *tcn
        {
            return true;
        }
        let existing_url = primary_service_url(svc);
        let existing_host = existing_url.and_then(extract_host);
        if let (Some(rd), Some(existing_rd)) = (
            root_domain,
            existing_host.as_deref().and_then(extract_root_domain),
        ) && rd == existing_rd
        {
            return true;
        }
        if let (Some(tc), Some(ec)) = (
            target_canonical_lower.as_deref(),
            existing_host
                .as_deref()
                .and_then(canonical_name_for_domain)
                .map(|n| n.trim().to_lowercase()),
        ) && tc == ec
        {
            return true;
        }
        if let Some(tk) = target_inst_key
            && canonical_institution_key(&svc.name, existing_url, category) == Some(tk)
        {
            return true;
        }
    }
    false
}

/// Only high-value contracted household categories (finance, payment/ETC, insurance,
/// utility/telecom, government) are backfilled from Vaultwarden to avoid pulling in
/// throwaway web logins or personal accounts.
fn is_major_vault_service(category: ServiceCategory) -> bool {
    matches!(
        category,
        ServiceCategory::Bank
            | ServiceCategory::Securities
            | ServiceCategory::CreditCard
            | ServiceCategory::Payment
            | ServiceCategory::Insurance
            | ServiceCategory::Utility
            | ServiceCategory::Government
    )
}

fn should_prefer_canonical_name(raw_name: &str, host: Option<&str>) -> bool {
    let trimmed = raw_name.trim();
    if trimmed.contains("://") {
        return true;
    }
    if let Some(h) = host
        && (trimmed.eq_ignore_ascii_case(h)
            || extract_root_domain(h).is_some_and(|rd| trimmed.eq_ignore_ascii_case(&rd)))
    {
        return true;
    }
    false
}

#[derive(Default)]
struct PlannedVaultDedup {
    domains: HashSet<String>,
    names: HashSet<String>,
    canonicals: HashSet<String>,
    inst_keys: HashSet<&'static str>,
}

impl PlannedVaultDedup {
    fn try_claim(
        &mut self,
        root_domain: Option<String>,
        norm_name: String,
        canonical_key: Option<String>,
        inst_key: Option<&'static str>,
    ) -> bool {
        if root_domain
            .as_ref()
            .is_some_and(|rd| self.domains.contains(rd))
            || (!norm_name.is_empty() && self.names.contains(&norm_name))
            || canonical_key
                .as_ref()
                .is_some_and(|ck| self.canonicals.contains(ck))
            || inst_key.is_some_and(|ik| self.inst_keys.contains(&ik))
        {
            return false;
        }
        if let Some(rd) = root_domain {
            self.domains.insert(rd);
        }
        if !norm_name.is_empty() {
            self.names.insert(norm_name);
        }
        if let Some(ck) = canonical_key {
            self.canonicals.insert(ck);
        }
        if let Some(ik) = inst_key {
            self.inst_keys.insert(ik);
        }
        true
    }
}

/// Selects unlinked major services from `service-ledger`'s Vaultwarden sync cache for safe,
/// idempotent backfill registration. Skips already-linked ciphers, existing services, private/LAN
/// hosts, personal email relays, and unknown/non-major logins.
#[must_use]
pub fn plan_vault_major_service_backfills(
    existing_services: &[ServiceLedgerRecord],
    vault_items: &[ServiceLedgerVaultItem],
) -> Vec<VaultBackfillPlan> {
    let linked_ciphers: HashSet<&str> = existing_services
        .iter()
        .flat_map(|svc| svc.vault_links.iter().map(|link| link.cipher_id.as_str()))
        .collect();

    let mut dedup = PlannedVaultDedup::default();
    let mut plans = Vec::new();

    for item in vault_items {
        if linked_ciphers.contains(item.cipher_id.as_str()) {
            continue;
        }
        let Some(clean_name) = sanitize_service_name(&item.name) else {
            continue;
        };

        // Pick first valid public http(s) origin. If the item only has private/LAN URLs, skip it.
        let mut saw_any_http_uri = false;
        let mut public_origin: Option<String> = None;
        for raw_uri in &item.uris {
            let trimmed = raw_uri.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                saw_any_http_uri = true;
            }
            if let Some(origin) = normalize_service_origin(trimmed)
                && let Some(host) = extract_host(&origin)
                && !is_private_or_internal_host(&host)
            {
                public_origin = Some(origin);
                break;
            }
        }
        if saw_any_http_uri && public_origin.is_none() {
            continue;
        }

        let host = public_origin.as_deref().and_then(extract_host);
        let root_domain = host.as_deref().and_then(extract_root_domain);
        if let (Some(h), Some(rd)) = (host.as_deref(), root_domain.as_deref())
            && is_excluded_domain(h, rd)
        {
            continue;
        }

        let canonical_name = host.as_deref().and_then(|h| {
            canonical_name_for_domain(h).map(str::to_owned).or_else(|| {
                crate::email_classifier::infer_known_domain_service_name(h, &clean_name)
            })
        });

        let category =
            infer_service_category(&clean_name, public_origin.as_deref(), host.as_deref(), None);
        if !is_major_vault_service(category) {
            continue;
        }

        if vault_item_matches_existing(
            existing_services,
            &clean_name,
            canonical_name.as_deref(),
            root_domain.as_deref(),
            public_origin.as_deref(),
            category,
        ) {
            continue;
        }

        let inst_key = canonical_institution_key(&clean_name, public_origin.as_deref(), category);
        let canonical_key = canonical_name
            .as_deref()
            .map(normalize_entity_key)
            .filter(|k| !k.is_empty());

        let final_name = match canonical_name {
            Some(canon) if should_prefer_canonical_name(&clean_name, host.as_deref()) => canon,
            _ => clean_name,
        };
        let norm_final_name = normalize_entity_key(&final_name);
        if !dedup.try_claim(root_domain, norm_final_name, canonical_key, inst_key) {
            continue;
        }

        plans.push(VaultBackfillPlan {
            cipher_id: item.cipher_id.clone(),
            service_name: final_name,
            website_url: public_origin,
            category,
            source: "Vaultwarden".to_owned(),
        });
    }

    plans
}

// ---- Financial account candidate reconciliation against `money-ledger` ----

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FinancialAccountCandidate {
    pub service_id: i64,
    pub service_name: String,
    pub category: ServiceCategory,
    pub suggested_account_kind: String,
    pub website_url: Option<String>,
    pub source: String,
    pub vault_linked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MatchedFinancialAccount {
    pub service_id: i64,
    pub service_name: String,
    pub category: ServiceCategory,
    pub account_id: i64,
    pub account_name: String,
    pub account_kind: String,
    pub institution: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FinancialAccountReconciliation {
    pub total_financial_services: usize,
    pub matched_accounts: usize,
    pub unregistered_count: usize,
    pub candidates: Vec<FinancialAccountCandidate>,
    pub matched: Vec<MatchedFinancialAccount>,
}

fn normalize_entity_key(raw: &str) -> String {
    let mut s = normalize_ascii_folding(raw);
    for suffix in ["株式会社", "(株)", "（株）", "合同会社", "有限会社"] {
        s = s.replace(suffix, "");
    }
    s.chars()
        .filter(|c| {
            !matches!(
                c,
                ' ' | '\t'
                    | '\n'
                    | '\r'
                    | '・'
                    | '-'
                    | '_'
                    | '/'
                    | '('
                    | ')'
                    | '（'
                    | '）'
                    | '【'
                    | '】'
                    | '.'
                    | ','
            )
        })
        .collect()
}

type InstitutionRule = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

const BANK_INSTITUTION_RULES: &[InstitutionRule] = &[
    (
        "jibunbank",
        &["jibunbank.co.jp"],
        &["auじぶん銀行", "じぶん銀行"],
    ),
    ("rakuten_bank", &["rakuten-bank.co.jp"], &["楽天銀行"]),
    (
        "sbi_netbk",
        &["netbk.co.jp"],
        &["住信sbiネット銀行", "sbiネット銀行"],
    ),
    ("smbc_bank", &["smbc.co.jp"], &["三井住友銀行", "smbc銀行"]),
    ("mufg_bank", &["bk.mufg.jp"], &["三菱ufj銀行", "mufg銀行"]),
    ("mizuho_bank", &["mizuhobank.co.jp"], &["みずほ銀行"]),
    ("sony_bank", &["sonybank.jp"], &["ソニー銀行", "sonybank"]),
    (
        "paypay_bank",
        &["paypay-bank.co.jp", "japannetbank.co.jp"],
        &["paypay銀行", "ジャパンネット銀行"],
    ),
    ("aeon_bank", &["aeonbank.co.jp"], &["イオン銀行"]),
    (
        "jp_bank",
        &["jp-bank.japanpost.jp"],
        &["ゆうちょ銀行", "ゆうちょダイレクト", "ゆうちょ"],
    ),
    (
        "sbi_shinsei",
        &["sbishinseibank.co.jp", "shinseibank.com"],
        &["sbi新生銀行", "新生銀行"],
    ),
    (
        "resona_bank",
        &["resonabank.co.jp", "resona-gr.co.jp"],
        &["りそな銀行"],
    ),
    ("seven_bank", &["sevenbank.co.jp"], &["セブン銀行"]),
    ("lawson_bank", &["lawsonbank.jp"], &["ローソン銀行"]),
    (
        "gmo_aozora",
        &["gmo-aozora.com"],
        &["gmoあおぞらネット銀行", "あおぞらネット銀行"],
    ),
    ("smtb", &["smtb.jp"], &["三井住友信託銀行"]),
    ("mufg_trust", &["tr.mufg.jp"], &["三菱ufj信託銀行"]),
    (
        "prestia",
        &["prestia.jp", "smbctb.co.jp"],
        &["smbc信託銀行", "プレスティア"],
    ),
];

const SECURITIES_INSTITUTION_RULES: &[InstitutionRule] = &[
    ("sbi_sec", &["sbisec.co.jp"], &["sbi証券"]),
    ("rakuten_sec", &["rakuten-sec.co.jp"], &["楽天証券"]),
    (
        "monex_sec",
        &["monex.co.jp"],
        &["マネックス証券", "マネックス"],
    ),
    (
        "kabu_sec",
        &["kabu.com", "kabu.co.jp"],
        &[
            "auカブコム証券",
            "カブコム",
            "三菱ufjeスマート証券",
            "eスマート証券",
        ],
    ),
    (
        "marusan_sec",
        &["marusan-sec.co.jp", "03trade.com"],
        &["丸三証券", "マルサントレード"],
    ),
    ("nomura_sec", &["nomura.co.jp"], &["野村證券", "野村証券"]),
    ("daiwa_sec", &["daiwa.jp", "daiwa.co.jp"], &["大和証券"]),
    (
        "smbcnikko_sec",
        &["smbcnikko.co.jp"],
        &["smbc日興証券", "日興証券"],
    ),
    ("matsui_sec", &["matsui.co.jp"], &["松井証券"]),
    ("click_sec", &["click-sec.com"], &["gmoクリック証券"]),
    (
        "wealthnavi",
        &["wealthnavi.com"],
        &["ウェルスナビ", "wealthnavi"],
    ),
    ("paypay_sec", &["paypay-sec.co.jp"], &["paypay証券"]),
    ("moomoo_sec", &["moomoo.com"], &["moomoo証券", "moomoo"]),
];

const CARD_INSTITUTION_RULES: &[InstitutionRule] = &[
    (
        "smbc_card",
        &["vpass.ne.jp", "smbc-card.com"],
        &["三井住友カード", "vpass", "olive"],
    ),
    ("rakuten_card", &["rakuten-card.co.jp"], &["楽天カード"]),
    ("jcb_card", &["jcb.co.jp"], &["jcbカード", "myjcb", "jcb"]),
    (
        "epos_card",
        &["eposcard.co.jp"],
        &["エポスカード", "エポス"],
    ),
    (
        "amex_card",
        &["americanexpress.com", "aexp.com"],
        &["americanexpress", "アメックス", "amex"],
    ),
    (
        "saison_card",
        &["saisoncard.co.jp", "saisonid.com", "a-q-f.com"],
        &["セゾンカード", "セゾン"],
    ),
    ("d_card", &["d-card.jp"], &["dカード"]),
    (
        "dc_card",
        &["dccard.co.jp", "cr.mufg.jp", "mufgcard.com", "nicos.co.jp"],
        &["dcカード", "三菱ufjニコス", "mufgカード", "ニコス"],
    ),
    (
        "aeon_card",
        &["aeoncredit.co.jp", "aeonsquare.net"],
        &["イオンカード"],
    ),
    ("paypay_card", &["paypay-card.co.jp"], &["paypayカード"]),
    (
        "view_card",
        &["viewcard.co.jp", "viewsnet.jp"],
        &["ビューカード"],
    ),
    ("orico_card", &["orico.co.jp"], &["オリコカード", "オリコ"]),
    (
        "jaccs_card",
        &["jaccs.co.jp"],
        &["ジャックスカード", "ジャックス"],
    ),
    ("life_card", &["lifecard.co.jp"], &["ライフカード"]),
    ("aupay_card", &["kddi-fs.com"], &["aupayカード"]),
    ("diners_card", &["diners.co.jp"], &["ダイナース"]),
    ("recruit_card", &["recruit-card.jp"], &["リクルートカード"]),
];

/// Maps known Japanese/global financial institutions to a canonical key scoped by account kind.
fn canonical_institution_key(
    name: &str,
    website_url: Option<&str>,
    kind: ServiceCategory,
) -> Option<&'static str> {
    let host = website_url.and_then(extract_host);
    let norm = normalize_entity_key(name);
    let rules = match kind {
        ServiceCategory::Bank => BANK_INSTITUTION_RULES,
        ServiceCategory::Securities => SECURITIES_INSTITUTION_RULES,
        ServiceCategory::CreditCard => CARD_INSTITUTION_RULES,
        _ => return None,
    };
    match_institution_rules(rules, host.as_deref(), &norm)
}

fn match_institution_rules(
    rules: &[(&'static str, &[&str], &[&str])],
    host: Option<&str>,
    norm_name: &str,
) -> Option<&'static str> {
    if let Some(h) = host
        && let Some((key, _, _)) = rules
            .iter()
            .find(|(_, domains, _)| domain_matches(h, domains))
    {
        return Some(*key);
    }
    if !norm_name.is_empty() {
        for (key, _, aliases) in rules {
            if aliases.iter().any(|alias| norm_name.contains(alias)) {
                return Some(*key);
            }
        }
    }
    None
}

fn service_matches_account(
    svc: &ServiceLedgerRecord,
    svc_cat: ServiceCategory,
    account: &MoneyLedgerAccount,
) -> bool {
    if account.kind != svc_cat.as_str() {
        return false;
    }

    let svc_url = primary_service_url(svc);

    let svc_key = canonical_institution_key(&svc.name, svc_url, svc_cat);
    let acc_key = account
        .institution
        .as_deref()
        .and_then(|inst| canonical_institution_key(inst, None, svc_cat))
        .or_else(|| canonical_institution_key(&account.name, None, svc_cat));

    if let (Some(sk), Some(ak)) = (svc_key, acc_key) {
        return sk == ak;
    }

    let svc_norm = normalize_entity_key(&svc.name);
    if svc_norm.is_empty() {
        return false;
    }
    let acc_candidates = [Some(account.name.as_str()), account.institution.as_deref()];
    for raw in acc_candidates.into_iter().flatten() {
        let acc_norm = normalize_entity_key(raw);
        if acc_norm.is_empty() {
            continue;
        }
        if svc_norm == acc_norm {
            return true;
        }
        if svc_norm.chars().count() >= 3
            && acc_norm.chars().count() >= 3
            && (svc_norm.contains(&acc_norm) || acc_norm.contains(&svc_norm))
        {
            return true;
        }
    }
    false
}

/// Reconciles `bank`, `securities`, and `credit_card` services from `service-ledger` against
/// `money-ledger` accounts and returns both matched accounts and unregistered account candidates.
#[must_use]
pub fn reconcile_financial_account_candidates(
    services: &[ServiceLedgerRecord],
    accounts: &[MoneyLedgerAccount],
) -> FinancialAccountReconciliation {
    let mut matched = Vec::new();
    let mut candidates = Vec::new();

    for svc in services {
        let Some(cat) = ServiceCategory::parse(&svc.category) else {
            continue;
        };
        if !cat.is_financial_account() {
            continue;
        }

        if let Some(acc) = accounts
            .iter()
            .find(|a| service_matches_account(svc, cat, a))
        {
            matched.push(MatchedFinancialAccount {
                service_id: svc.id,
                service_name: svc.name.clone(),
                category: cat,
                account_id: acc.id,
                account_name: acc.name.clone(),
                account_kind: acc.kind.clone(),
                institution: acc.institution.clone(),
            });
        } else {
            candidates.push(FinancialAccountCandidate {
                service_id: svc.id,
                service_name: svc.name.clone(),
                category: cat,
                suggested_account_kind: cat.as_str().to_owned(),
                website_url: svc.website_url.clone(),
                source: svc.source.clone(),
                vault_linked: !svc.vault_links.is_empty(),
            });
        }
    }

    candidates.sort_by(|a, b| {
        a.category
            .financial_sort_rank()
            .cmp(&b.category.financial_sort_rank())
            .then_with(|| a.service_name.cmp(&b.service_name))
            .then_with(|| a.service_id.cmp(&b.service_id))
    });
    matched.sort_by(|a, b| {
        a.category
            .financial_sort_rank()
            .cmp(&b.category.financial_sort_rank())
            .then_with(|| a.service_name.cmp(&b.service_name))
            .then_with(|| a.service_id.cmp(&b.service_id))
    });

    let total_financial_services = matched.len() + candidates.len();
    FinancialAccountReconciliation {
        total_financial_services,
        matched_accounts: matched.len(),
        unregistered_count: candidates.len(),
        candidates,
        matched,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_service(
        id: i64,
        name: &str,
        website_url: Option<&str>,
        category: &str,
    ) -> ServiceLedgerRecord {
        ServiceLedgerRecord {
            id,
            name: name.to_owned(),
            website_url: website_url.map(str::to_owned),
            address_change_url: None,
            change_method: "unknown".to_owned(),
            address_status: "unknown".to_owned(),
            category: category.to_owned(),
            source: "Gmail (2026-05)".to_owned(),
            note: String::new(),
            vault_links: Vec::new(),
        }
    }

    fn mk_vault_item(cipher_id: &str, name: &str, uri: &str) -> ServiceLedgerVaultItem {
        ServiceLedgerVaultItem {
            cipher_id: cipher_id.to_owned(),
            name: name.to_owned(),
            uris: vec![uri.to_owned()],
            url: String::new(),
        }
    }

    type CategoryCase = (
        &'static str,
        Option<&'static str>,
        Option<&'static str>,
        Option<&'static str>,
        ServiceCategory,
    );

    const FINANCIAL_AND_PUBLIC_CASES: &[CategoryCase] = &[
        (
            "auじぶん銀行",
            Some("https://jibunbank.co.jp"),
            None,
            None,
            ServiceCategory::Bank,
        ),
        (
            "イオン銀行",
            Some("https://www.aeonbank.co.jp"),
            None,
            None,
            ServiceCategory::Bank,
        ),
        (
            "楽天銀行",
            Some("https://rakuten-bank.co.jp"),
            None,
            None,
            ServiceCategory::Bank,
        ),
        ("クラウド銀行", None, None, None, ServiceCategory::Bank),
        (
            "SBI証券",
            Some("https://sbisec.co.jp"),
            None,
            None,
            ServiceCategory::Securities,
        ),
        (
            "三菱UFJ eスマート証券",
            Some("https://kabu.com"),
            None,
            None,
            ServiceCategory::Securities,
        ),
        (
            "丸三証券",
            Some("https://www.03trade.com"),
            None,
            None,
            ServiceCategory::Securities,
        ),
        (
            "サンプル証券",
            None,
            None,
            None,
            ServiceCategory::Securities,
        ),
        (
            "三井住友カード",
            Some("https://www.vpass.ne.jp"),
            None,
            None,
            ServiceCategory::CreditCard,
        ),
        (
            "DCカード",
            Some("https://www.dccard.co.jp"),
            None,
            None,
            ServiceCategory::CreditCard,
        ),
        (
            "楽天カード",
            Some("https://rakuten-card.co.jp"),
            None,
            None,
            ServiceCategory::CreditCard,
        ),
        (
            "PayPay",
            Some("https://paypay.ne.jp"),
            None,
            None,
            ServiceCategory::Payment,
        ),
        (
            "ETCマイレージ",
            Some("https://www.smile-etc.jp"),
            None,
            None,
            ServiceCategory::Payment,
        ),
        (
            "ライフネット生命",
            Some("https://www.lifenet-seimei.co.jp"),
            None,
            None,
            ServiceCategory::Insurance,
        ),
        (
            "東京海上日動",
            None,
            None,
            Some("doc_type:insurance"),
            ServiceCategory::Insurance,
        ),
        (
            "国税庁 e-Tax",
            Some("https://www.e-tax.nta.go.jp"),
            None,
            None,
            ServiceCategory::Government,
        ),
        (
            "マイナポータル",
            Some("https://myna.go.jp"),
            None,
            None,
            ServiceCategory::Government,
        ),
        (
            "渋谷区役所",
            Some("https://www.city.shibuya.tokyo.lg.jp"),
            None,
            None,
            ServiceCategory::Government,
        ),
        (
            "マイナンバーカード",
            None,
            None,
            None,
            ServiceCategory::Government,
        ),
    ];

    const GENERAL_AND_UNKNOWN_CASES: &[CategoryCase] = &[
        (
            "東京電力",
            Some("https://tepco.co.jp"),
            None,
            None,
            ServiceCategory::Utility,
        ),
        (
            "シン・エナジー",
            Some("https://symenergy.co.jp"),
            None,
            None,
            ServiceCategory::Utility,
        ),
        (
            "IIJmio",
            Some("https://www.iijmio.jp"),
            None,
            None,
            ServiceCategory::Utility,
        ),
        (
            "Amazon",
            Some("https://amazon.co.jp"),
            None,
            None,
            ServiceCategory::Shopping,
        ),
        (
            "ヨドバシ.com",
            Some("https://www.yodobashi.com"),
            None,
            None,
            ServiceCategory::Shopping,
        ),
        (
            "楽天市場",
            Some("https://rakuten.co.jp"),
            None,
            None,
            ServiceCategory::Shopping,
        ),
        (
            "GitHub",
            Some("https://github.com"),
            None,
            None,
            ServiceCategory::Dev,
        ),
        (
            "Cloudflare",
            Some("https://dash.cloudflare.com"),
            None,
            None,
            ServiceCategory::Dev,
        ),
        (
            "さくらインターネット",
            Some("https://sakura.ad.jp"),
            None,
            None,
            ServiceCategory::Dev,
        ),
        (
            "Amazon Web Services",
            Some("https://aws.amazon.com"),
            None,
            None,
            ServiceCategory::Dev,
        ),
        (
            "Netflix",
            Some("https://netflix.com"),
            None,
            None,
            ServiceCategory::Web,
        ),
        (
            "Google",
            Some("https://google.com"),
            None,
            None,
            ServiceCategory::Web,
        ),
        (
            "ハピタス",
            Some("https://hapitas.jp"),
            None,
            None,
            ServiceCategory::Web,
        ),
        (
            "Acme Unknown Widget",
            Some("https://acme-unknown-widget.example"),
            None,
            None,
            ServiceCategory::Other,
        ),
        ("地元ベーカリー", None, None, None, ServiceCategory::Other),
        (
            "地方互助会",
            None,
            None,
            Some("bank_movement"),
            ServiceCategory::Bank,
        ),
        (
            "ブティック投資",
            None,
            None,
            Some("securities_trade"),
            ServiceCategory::Securities,
        ),
    ];

    fn assert_category_cases(cases: &[CategoryCase]) {
        for &(name, url, domain, ctx, expected) in cases {
            assert_eq!(
                infer_service_category(name, url, domain, ctx),
                expected,
                "failed category inference for name={name:?} url={url:?}"
            );
        }
    }

    #[test]
    fn infers_financial_and_public_categories() {
        assert_category_cases(FINANCIAL_AND_PUBLIC_CASES);
    }

    #[test]
    fn infers_utility_shopping_dev_web_context_and_unknown_defaults() {
        assert_category_cases(GENERAL_AND_UNKNOWN_CASES);
    }

    #[test]
    fn disambiguates_conglomerates_by_name_and_subdomain() {
        assert_eq!(
            infer_service_category("楽天銀行", Some("https://rakuten.co.jp"), None, None),
            ServiceCategory::Bank,
            "name must override conglomerate shopping root domain"
        );
        assert_eq!(
            infer_service_category(
                "楽天モバイル",
                Some("https://mobile.rakuten.co.jp"),
                None,
                None
            ),
            ServiceCategory::Utility,
            "mobile subdomain must classify as utility"
        );
        assert_eq!(
            infer_service_category("AWS", Some("https://amazon.com"), None, None),
            ServiceCategory::Dev,
            "AWS name on amazon.com must classify as dev"
        );
        assert_eq!(
            infer_service_category("ソフトバンク", Some("https://softbank.jp"), None, None),
            ServiceCategory::Utility,
            "SoftBank must not match English 'bank' keyword"
        );
    }

    #[test]
    fn plans_idempotent_reclassification_for_unclassified_records_only() {
        let mut with_vault_uri = mk_service(3, "未命名アカウント", None, "other");
        with_vault_uri.vault_links.push(ServiceLedgerVaultLink {
            cipher_id: "c-aeon".to_owned(),
            name: "イオン銀行".to_owned(),
            uris: vec!["https://www.aeonbank.co.jp".to_owned()],
            status: "confirmed".to_owned(),
            source: "auto".to_owned(),
            url: "https://vault.example/#/item/c-aeon".to_owned(),
        });

        let services = vec![
            mk_service(1, "auじぶん銀行", Some("https://jibunbank.co.jp"), "other"),
            mk_service(
                2,
                "楽天カード",
                Some("https://rakuten-card.co.jp"),
                "credit_card",
            ),
            with_vault_uri,
            mk_service(
                4,
                "謎の地域サイト",
                Some("https://local-mystery.example"),
                "other",
            ),
            mk_service(5, "手動分類済み", Some("https://github.com"), "web"),
        ];

        let plans = plan_service_reclassifications(&services);
        assert_eq!(
            plans.len(),
            2,
            "only 'other' records with non-other inference should be planned"
        );
        assert_eq!(
            plans[0].service_id, 1,
            "bank service should be reclassified"
        );
        assert_eq!(plans[0].to_category, ServiceCategory::Bank, "id 1 -> bank");
        assert_eq!(
            plans[1].service_id, 3,
            "vault URI fallback should classify id 3"
        );
        assert_eq!(plans[1].to_category, ServiceCategory::Bank, "id 3 -> bank");
    }

    #[test]
    fn plans_vault_major_service_backfills_safely_and_deduplicates() {
        let mut linked_svc = mk_service(1, "SBI証券", Some("https://sbisec.co.jp"), "securities");
        linked_svc.vault_links.push(ServiceLedgerVaultLink {
            cipher_id: "c-sbi".to_owned(),
            name: "SBI証券".to_owned(),
            uris: vec!["https://sbisec.co.jp".to_owned()],
            status: "confirmed".to_owned(),
            source: "auto".to_owned(),
            url: String::new(),
        });
        let existing = vec![
            linked_svc,
            mk_service(2, "東京電力", Some("https://tepco.co.jp"), "utility"),
        ];

        let vault_items = vec![
            mk_vault_item("c-sbi", "SBI証券", "https://www.sbisec.co.jp/login"),
            mk_vault_item(
                "c-tepco",
                "くらしTEPCO",
                "https://www.kurashi.tepco.co.jp/login",
            ),
            mk_vault_item(
                "c-aeon",
                "イオン銀行",
                "https://www.aeonbank.co.jp/login?token=secret",
            ),
            mk_vault_item("c-aeon-2", "イオン銀行 家族", "https://ib.aeonbank.co.jp/"),
            mk_vault_item("c-kabu", "auカブコム証券", "https://kabu.com/default.aspx"),
            mk_vault_item("c-marusan", "丸三証券", "https://www.03trade.com/"),
            mk_vault_item("c-dc", "DCカード", "https://www.dccard.co.jp/"),
            mk_vault_item("c-sym", "シン・エナジー", "https://mypage.symenergy.co.jp/"),
            mk_vault_item("c-etc", "ETCマイレージ", "https://www.smile-etc.jp/"),
            mk_vault_item("c-lan", "自宅ルーター", "http://192.168.1.1/admin"),
            mk_vault_item(
                "c-tailnet",
                "Homeserver Cloud",
                "http://homeserver.tailnet.ts.net:5022",
            ),
            mk_vault_item(
                "c-random",
                "Random Forum",
                "https://random-forum.example/login",
            ),
            mk_vault_item("c-gmail", "個人Gmail", "https://mail.google.com"),
        ];

        let plans = plan_vault_major_service_backfills(&existing, &vault_items);
        let names_and_cats: Vec<(&str, ServiceCategory)> = plans
            .iter()
            .map(|p| (p.service_name.as_str(), p.category))
            .collect();
        assert_eq!(
            names_and_cats,
            vec![
                ("イオン銀行", ServiceCategory::Bank),
                ("auカブコム証券", ServiceCategory::Securities),
                ("丸三証券", ServiceCategory::Securities),
                ("DCカード", ServiceCategory::CreditCard),
                ("シン・エナジー", ServiceCategory::Utility),
                ("ETCマイレージ", ServiceCategory::Payment),
            ],
            "expected major unlinked services without duplicates, private hosts, or personal web logins"
        );
        assert_eq!(
            plans[0].website_url.as_deref(),
            Some("https://www.aeonbank.co.jp"),
            "query string and path must be stripped from vault URI origin"
        );
    }

    #[test]
    fn reconciles_financial_services_against_money_ledger_accounts_strictly_by_kind() {
        let services = vec![
            mk_service(1, "auじぶん銀行", Some("https://jibunbank.co.jp"), "bank"),
            mk_service(2, "イオン銀行", Some("https://aeonbank.co.jp"), "bank"),
            mk_service(
                3,
                "三菱UFJ eスマート証券",
                Some("https://kabu.com"),
                "securities",
            ),
            mk_service(4, "丸三証券", Some("https://03trade.com"), "securities"),
            mk_service(
                5,
                "三井住友カード",
                Some("https://vpass.ne.jp"),
                "credit_card",
            ),
            mk_service(6, "DCカード", Some("https://dccard.co.jp"), "credit_card"),
            mk_service(7, "楽天銀行", Some("https://rakuten-bank.co.jp"), "bank"),
            // Non-financial categories must be excluded from financial account candidates
            mk_service(
                8,
                "シン・エナジー",
                Some("https://symenergy.co.jp"),
                "utility",
            ),
            mk_service(9, "ETCマイレージ", Some("https://smile-etc.jp"), "payment"),
        ];

        let accounts = vec![
            MoneyLedgerAccount {
                id: 10,
                name: "生活費口座".to_owned(),
                kind: "bank".to_owned(),
                institution: Some("auじぶん銀行".to_owned()),
            },
            MoneyLedgerAccount {
                id: 11,
                name: "auカブコム証券".to_owned(),
                kind: "securities".to_owned(),
                institution: None,
            },
            MoneyLedgerAccount {
                id: 12,
                name: "三井住友カード (NL)".to_owned(),
                kind: "credit_card".to_owned(),
                institution: Some("三井住友カード".to_owned()),
            },
            // Same conglomerate (楽天) but credit_card, NOT bank! Must not match 楽天銀行.
            MoneyLedgerAccount {
                id: 13,
                name: "楽天カード".to_owned(),
                kind: "credit_card".to_owned(),
                institution: Some("楽天カード".to_owned()),
            },
        ];

        let recon = reconcile_financial_account_candidates(&services, &accounts);
        assert_eq!(
            recon.total_financial_services, 7,
            "7 financial services total"
        );
        assert_eq!(recon.matched_accounts, 3, "3 matched accounts");
        assert_eq!(recon.unregistered_count, 4, "4 unregistered candidates");

        let cand_names: Vec<(&str, &str)> = recon
            .candidates
            .iter()
            .map(|c| (c.service_name.as_str(), c.suggested_account_kind.as_str()))
            .collect();
        assert_eq!(
            cand_names,
            vec![
                ("イオン銀行", "bank"),
                ("楽天銀行", "bank"),
                ("丸三証券", "securities"),
                ("DCカード", "credit_card"),
            ],
            "unregistered candidates sorted by kind then name"
        );
    }

    const PRODUCTION_DOMAIN_ALIAS_CASES: &[CategoryCase] = &[
        // Securities
        (
            "Login",
            Some("https://s20.kabu.co.jp/members/"),
            None,
            None,
            ServiceCategory::Securities,
        ),
        // Utility
        (
            "SymEnergy",
            Some("https://www.symenergy.net/login"),
            None,
            None,
            ServiceCategory::Utility,
        ),
        (
            "Tabal",
            Some("https://www.tabal.jp/"),
            None,
            None,
            ServiceCategory::Utility,
        ),
        (
            "ENEOS",
            Some("https://ouchi-eneos.jp/"),
            None,
            None,
            ServiceCategory::Utility,
        ),
        (
            "ruum",
            Some("https://ruum.me/"),
            None,
            None,
            ServiceCategory::Utility,
        ),
        // Credit card
        (
            "Saison ID",
            Some("https://www.saisonid.com/"),
            None,
            None,
            ServiceCategory::CreditCard,
        ),
        (
            "Recruit",
            Some("https://recruit-card.jp/"),
            None,
            None,
            ServiceCategory::CreditCard,
        ),
        (
            "AEON Square",
            Some("https://www.aeonsquare.net/"),
            None,
            None,
            ServiceCategory::CreditCard,
        ),
        // Insurance
        (
            "SBI",
            Some("https://www.sbisonpo.co.jp/"),
            None,
            None,
            ServiceCategory::Insurance,
        ),
        (
            "TMNF",
            Some("https://www.tmnf.jp/"),
            None,
            None,
            ServiceCategory::Insurance,
        ),
        (
            "Taiyo",
            Some("https://www.taiyo-seimei.co.jp/"),
            None,
            None,
            ServiceCategory::Insurance,
        ),
        // Payment
        (
            "PiTaPa",
            Some("https://www.pitapa.com/"),
            None,
            None,
            ServiceCategory::Payment,
        ),
        (
            "Pokepay",
            Some("https://pokepay.jp/"),
            None,
            None,
            ServiceCategory::Payment,
        ),
        (
            "BitCash",
            Some("https://bitcash.co.jp/"),
            None,
            None,
            ServiceCategory::Payment,
        ),
    ];

    #[test]
    fn infers_production_vaultwarden_domain_aliases_and_categories() {
        assert_category_cases(PRODUCTION_DOMAIN_ALIAS_CASES);

        assert_eq!(
            canonical_name_for_domain("s20.kabu.co.jp"),
            Some("三菱UFJ eスマート証券"),
            "kabu.co.jp must map to 三菱UFJ eスマート証券"
        );
        assert_eq!(
            canonical_name_for_domain("www.symenergy.net"),
            Some("シン・エナジー"),
            "symenergy.net must map to シン・エナジー"
        );
        assert_eq!(
            canonical_name_for_domain("www.saisonid.com"),
            Some("セゾンカード"),
            "saisonid.com must map to セゾンカード"
        );
    }

    #[test]
    fn vault_backfill_deduplicates_alias_domains_and_selects_unregistered_tabal() {
        let existing = vec![
            mk_service(1, "auカブコム証券", Some("https://kabu.com"), "securities"),
            mk_service(2, "SymEnergy", Some("https://symenergy.co.jp"), "utility"),
            mk_service(
                3,
                "Netアンサー",
                Some("https://www.saisoncard.co.jp"),
                "credit_card",
            ),
        ];

        let vault_items = vec![
            mk_vault_item(
                "c-kabu-cojp",
                "s20.kabu.co.jp",
                "https://s20.kabu.co.jp/login",
            ),
            mk_vault_item(
                "c-sym-net",
                "SymEnergy Login",
                "https://www.symenergy.net/mypage",
            ),
            mk_vault_item("c-saison-id", "Saison ID", "https://www.saisonid.com/"),
            mk_vault_item("c-tabal", "tabal.jp", "https://www.tabal.jp/login"),
        ];

        let plans = plan_vault_major_service_backfills(&existing, &vault_items);
        assert_eq!(
            plans.len(),
            1,
            "alias domains for kabu/symenergy/saison must be deduplicated, leaving only tabal.jp"
        );
        assert_eq!(plans[0].cipher_id, "c-tabal");
        assert_eq!(plans[0].category, ServiceCategory::Utility);
        assert_eq!(plans[0].service_name, "NTTファイナンス Tabal");
        assert_eq!(
            plans[0].website_url.as_deref(),
            Some("https://www.tabal.jp")
        );
    }
}
