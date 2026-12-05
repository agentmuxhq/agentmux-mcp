//! Calibrated 2-stage logistic regression stacker (`route-model.json`) matching
//! `routing-bench/eval_real_stacker.py` byte-for-byte.
//!
//! Stage A scores each of the top-K shortlisted thread candidates; Stage B predicts
//! `P(top-1 is correct)` and enforces the deterministic deictic safety guard before
//! allowing auto-routing.

use crate::vault::{ThreadCard, Vault};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const DEFAULT_MODEL_JSON: &str = include_str!("../assets/route-model.json");

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LinearModel {
    pub features: Vec<String>,
    pub mean: Vec<f64>,
    pub scale: Vec<f64>,
    pub coef: Vec<f64>,
    pub intercept: f64,
}

impl LinearModel {
    pub fn decision_function(&self, x: &[f64]) -> f64 {
        let mut z = self.intercept;
        for (i, val) in x.iter().enumerate() {
            if i < self.coef.len() && i < self.mean.len() && i < self.scale.len() {
                let sd = if self.scale[i].abs() > 1e-12 {
                    self.scale[i]
                } else {
                    1.0
                };
                z += self.coef[i] * ((val - self.mean[i]) / sd);
            }
        }
        z
    }

    pub fn predict_proba(&self, x: &[f64]) -> f64 {
        let z = self.decision_function(x);
        if z >= 0.0 {
            let ez = (-z).exp();
            1.0 / (1.0 + ez)
        } else {
            let ez = z.exp();
            ez / (1.0 + ez)
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RouteModel {
    pub version: u32,
    pub trained_at: String,
    pub top_k: usize,
    pub tau: f64,
    pub certified: bool,
    pub stage_a: LinearModel,
    pub stage_b: LinearModel,
}

pub fn load(vault: &Vault) -> RouteModel {
    if let Ok(p) = std::env::var("AGENTMUX_ROUTE_MODEL_PATH") {
        if let Ok(raw) = std::fs::read_to_string(p) {
            if let Ok(m) = serde_json::from_str::<RouteModel>(&raw) {
                return m;
            }
        }
    }
    let custom = crate::config::home().join("route-model.json");
    if custom.is_file() {
        if let Ok(raw) = std::fs::read_to_string(custom) {
            if let Ok(m) = serde_json::from_str::<RouteModel>(&raw) {
                return m;
            }
        }
    }
    let _ = vault;
    serde_json::from_str(DEFAULT_MODEL_JSON).expect("embedded route-model.json is valid")
}

pub fn effective_tau(vault: &Vault, model: &RouteModel) -> f64 {
    vault
        .setting("router.route_threshold")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<f64>().ok())
        .map(|t| t.clamp(model.tau, 0.999))
        .unwrap_or(model.tau)
}

const GENERIC_LAYERS: &[&str] = &[
    "engine", "console", "cli", "sdk", "core", "api", "app", "web", "docs", "admin",
    "server", "client", "worker", "ui", "mobile", "website", "backend", "frontend",
    "shared", "common", "lib", "libs", "pkg", "pkgs", "plugin", "plugins",
];

const GENERIC_CONTAINERS: &[&str] = &[
    "monorepo", "projects", "project", "workspace", "workspaces", "repos", "repo",
    "apps", "packages", "services", "modules", "side-project", "src", "code", "work",
];

fn extract_domain_slug(text: &str) -> Option<String> {
    const TLDS: &[&str] = &[
        "io", "com", "dev", "app", "ai", "net", "org", "co", "so", "sh", "xyz",
        "tech", "cloud", "store", "site", "online", "me", "in", "bd",
    ];
    for tok in text.split(|c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | ',' | '"' | '\'' | '<' | '>' | '`')
    }) {
        let host = tok
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split(['/', ':', '?'])
            .next()
            .unwrap_or("")
            .to_lowercase();
        let parts: Vec<&str> = host.split('.').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 2 && TLDS.contains(parts.last().unwrap()) {
            let name = parts[parts.len() - 2];
            if name.len() >= 3
                && !matches!(name, "localhost" | "github" | "gitlab" | "google" | "example" | "gmail")
            {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// Infer a product/repo slug structurally (no hardcoded project lists):
/// 1. Explicit `@scope/sub[/...]` mentions (`@apito/engine` -> `apito`, `@org/suchok` -> `suchok`)
/// 2. Domain/website names (`apito.io` -> `apito`, `suchok.store` -> `suchok`)
/// 3. Concrete `raw_repo` folder leaf (ignoring generic containers like `monorepo` or `.code-workspace`)
pub fn extract_mentioned_repo(text: &str, raw_repo: &str) -> String {
    let t = text.to_lowercase();
    if let Some(at) = t.find('@') {
        let rest = &t[at + 1..];
        let segs: Vec<String> = rest
            .split('/')
            .take(4)
            .map(|s| {
                s.chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect::<String>()
            })
            .take_while(|s| !s.is_empty())
            .collect();
        if segs.len() >= 2 {
            let scope = &segs[0];
            let second = &segs[1];
            if segs.len() >= 3 && GENERIC_CONTAINERS.contains(&second.as_str()) {
                return segs[2].clone();
            }
            if GENERIC_LAYERS.contains(&second.as_str()) {
                return scope.clone();
            }
            return second.clone();
        }
    }
    if let Some(dom) = extract_domain_slug(&t) {
        return dom;
    }
    let r = raw_repo.trim().to_lowercase();
    if !r.is_empty() && !r.ends_with(".code-workspace") && r != "." {
        if let Some(last) = r.trim_end_matches('/').rsplit('/').next() {
            if !GENERIC_CONTAINERS.contains(&last) {
                return last.to_string();
            }
        }
    }
    String::new()
}

pub fn thread_repo_slug(card: &ThreadCard) -> String {
    let r = card.repo_path.trim().to_lowercase();
    if !r.is_empty() && !r.ends_with(".code-workspace") && r != "." {
        if let Some(last) = r.trim_end_matches('/').rsplit('/').next() {
            if !GENERIC_CONTAINERS.contains(&last) {
                return last.to_string();
            }
        }
    }
    extract_mentioned_repo(&format!("{} {} {}", card.room_name, card.title, card.card_text), "")
}

fn stop_words() -> HashSet<&'static str> {
    [
        "the", "a", "an", "is", "it", "to", "of", "and", "or", "in", "on", "for", "this", "that",
        "be", "it's", "its", "now", "again", "same", "please", "pls", "just", "can", "you", "i",
        "we", "my", "me", "check", "fix", "run", "do", "does", "did", "why", "what", "how", "ok",
        "okay", "also", "still", "koro", "korche", "korchi", "hoise", "hoyeche", "hocche",
        "dekhacche", "dekhay", "na", "nai", "ta", "ti", "ki", "keno", "abar", "ekta", "kaj",
        "thik", "ache", "achhe", "dao", "dite", "hobe", "holo", "kintu", "sathe", "por", "age",
        "jonno", "theke", "ar", "oita", "eta", "ota", "kore", "dekhte", "chai", "lagbe", "hoy",
        "dicchi", "dicche", "ashche", "asche", "korlam", "korbo", "kor", "dewa", "dewar", "jay",
        "jacche", "jabe", "pore", "hoini", "hoyni", "nao", "neo", "kothay", "kemne", "kivabe",
        "shob", "sob", "ekhon", "ekhono", "amar", "amader", "tomar", "apni", "bhai", "vai",
        "ektu", "আবার", "করো", "কর", "করেন", "হইছে", "হয়েছে", "হলো", "হল", "দাও", "দেন",
        "ঠিক", "কি", "কী", "না", "এটা", "ওটা", "ওইটা", "টা", "এখন", "আর",
    ]
    .into_iter()
    .collect()
}

fn has_deictic_word(text: &str) -> bool {
    let low = text.to_lowercase();
    if ["আবার", "ওটা", "এটা", "ঠিক"].iter().any(|w| low.contains(w)) {
        return true;
    }
    low.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| matches!(w, "it" | "that" | "this" | "same" | "again" | "abar" | "oita" | "eta" | "ota" | "ta"))
}

pub fn msg_features(text: &str, ctx_tokens: usize, has_ctx: bool) -> HashMap<String, f64> {
    let stop = stop_words();
    let low = text.to_lowercase();
    let content_words = low
        .split(|c: char| !c.is_alphanumeric() && !('\u{0980}'..='\u{09ff}').contains(&c))
        .filter(|t| !t.is_empty() && t.chars().count() > 1 && !stop.contains(*t))
        .count();
    let is_deictic = content_words <= 3 && has_deictic_word(text);

    let mut m = HashMap::new();
    m.insert("msg_chars_log".into(), (text.chars().count() as f64).ln_1p());
    m.insert("content_words".into(), content_words as f64);
    m.insert("is_deictic_short".into(), if is_deictic { 1.0 } else { 0.0 });
    m.insert("has_ctx".into(), if has_ctx { 1.0 } else { 0.0 });
    m.insert("ctx_tokens_log".into(), (ctx_tokens as f64).ln_1p());
    m
}

pub fn logit(p: f64) -> f64 {
    let p = p.clamp(1e-6, 1.0 - 1e-6);
    (p / (1.0 - p)).ln()
}

pub struct ScoreCandidate {
    pub card: ThreadCard,
    pub repo_slug: String,
    pub emb_sim: f64,
    pub rr_prob: f64,
    pub is_bound: bool,
}

pub struct ScoreResult {
    pub ranked_indices: Vec<usize>,
    pub stage_a_scores: Vec<f64>,
    pub p1: f64,
    pub deictic_blocked: bool,
    pub stage_b_features: HashMap<String, f64>,
}

/// Pure Stage A + Stage B scorer given pre-built Stage A matrices (also used for Python parity tests).
pub fn score_matrices(
    model: &RouteModel,
    stage_a_matrix: &[Vec<f64>],
    rerank_logits: &[f64],
    emb_sims: &[f64],
    cand_repos: &[String],
    asker_repo: &str,
    bound_idx: Option<usize>,
    msg_feats: &HashMap<String, f64>,
) -> ScoreResult {
    let n = stage_a_matrix.len();
    let z_a: Vec<f64> = stage_a_matrix
        .iter()
        .map(|row| model.stage_a.decision_function(row))
        .collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| z_a[b].total_cmp(&z_a[a]));
    let i1 = order[0];
    let i2 = if n > 1 { order[1] } else { i1 };

    let max_l = rerank_logits
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let mut q: Vec<f64> = rerank_logits.iter().map(|l| (l - max_l).exp()).collect();
    let q_sum: f64 = q.iter().sum::<f64>().max(1e-12);
    for v in &mut q {
        *v /= q_sum;
    }
    let denom = if n > 1 { (n as f64).ln() } else { 1.0 };
    let ent = -q
        .iter()
        .map(|p| p * (p + 1e-12).ln())
        .sum::<f64>()
        / denom;

    let repo1 = cand_repos.get(i1).map(String::as_str).unwrap_or("");
    let same_repo_others: Vec<f64> = if repo1.is_empty() {
        vec![]
    } else {
        (0..n)
            .filter(|&j| j != i1 && cand_repos.get(j).map(String::as_str).unwrap_or("") == repo1)
            .map(|j| rerank_logits[j])
            .collect()
    };
    let same_repo_margin = if same_repo_others.is_empty() {
        8.0
    } else {
        rerank_logits[i1]
            - same_repo_others
                .into_iter()
                .fold(f64::NEG_INFINITY, f64::max)
    };

    let other_e = if n > 1 {
        emb_sims
            .iter()
            .enumerate()
            .filter(|&(j, _)| j != i1)
            .map(|(_, &v)| v)
            .fold(f64::NEG_INFINITY, f64::max)
    } else {
        0.0
    };

    let rr_top = (0..n)
        .max_by(|&a, &b| rerank_logits[a].total_cmp(&rerank_logits[b]))
        .unwrap_or(0);
    let emb_top = (0..n)
        .max_by(|&a, &b| emb_sims[a].total_cmp(&emb_sims[b]))
        .unwrap_or(0);

    let has_bound = bound_idx.is_some();
    let is_bound_1 = bound_idx == Some(i1);
    let bound_gap = if is_bound_1 {
        0.0
    } else if let Some(bi) = bound_idx {
        rerank_logits[i1] - rerank_logits[bi]
    } else {
        8.0
    };
    let conflict = !asker_repo.is_empty()
        && asker_repo != repo1
        && order
            .iter()
            .take(5)
            .any(|&j| cand_repos.get(j).map(String::as_str) == Some(asker_repo));

    let mut f = HashMap::new();
    f.insert("l1".into(), rerank_logits[i1]);
    f.insert(
        "margin12".into(),
        if n > 1 {
            rerank_logits[i1] - rerank_logits[i2]
        } else {
            0.0
        },
    );
    f.insert("same_repo_margin".into(), same_repo_margin);
    f.insert("entropy".into(), ent);
    f.insert("top1_mass".into(), q[i1]);
    f.insert("e1".into(), emb_sims[i1]);
    f.insert("emb_margin".into(), emb_sims[i1] - other_e);
    f.insert("agree_rr_emb".into(), if rr_top == emb_top { 1.0 } else { 0.0 });
    f.insert("zA1".into(), z_a[i1]);
    f.insert(
        "zA_margin".into(),
        if n > 1 { z_a[i1] - z_a[i2] } else { 0.0 },
    );
    f.insert("is_bound_1".into(), if is_bound_1 { 1.0 } else { 0.0 });
    f.insert("has_bound".into(), if has_bound { 1.0 } else { 0.0 });
    f.insert("bound_gap".into(), bound_gap);
    f.insert(
        "bound_not_rr_top1".into(),
        if is_bound_1 && rr_top != i1 { 1.0 } else { 0.0 },
    );
    let is_deictic = msg_feats.get("is_deictic_short").copied().unwrap_or(0.0);
    f.insert(
        "bound_x_deictic".into(),
        if is_bound_1 { is_deictic } else { 0.0 },
    );
    f.insert(
        "same_repo_1".into(),
        if !asker_repo.is_empty() && asker_repo == repo1 {
            1.0
        } else {
            0.0
        },
    );
    f.insert("has_repo".into(), if !asker_repo.is_empty() { 1.0 } else { 0.0 });
    f.insert("repo_conflict".into(), if conflict { 1.0 } else { 0.0 });
    for (k, v) in msg_feats {
        f.insert(k.clone(), *v);
    }

    let b_vec: Vec<f64> = model
        .stage_b
        .features
        .iter()
        .map(|name| f.get(name).copied().unwrap_or(0.0))
        .collect();
    let mut p1 = model.stage_b.predict_proba(&b_vec);
    let has_ctx = msg_feats.get("has_ctx").copied().unwrap_or(0.0) > 0.0;
    let deictic_blocked = is_deictic >= 1.0 && !has_ctx && !has_bound;
    if deictic_blocked {
        p1 = 0.0;
    }

    ScoreResult {
        ranked_indices: order,
        stage_a_scores: z_a,
        p1,
        deictic_blocked,
        stage_b_features: f,
    }
}

pub fn score_candidates(
    model: &RouteModel,
    cands: &[ScoreCandidate],
    asker_repo: &str,
    question: &str,
) -> ScoreResult {
    let n = cands.len();
    let logits: Vec<f64> = cands.iter().map(|c| logit(c.rr_prob)).collect();
    let sims: Vec<f64> = cands.iter().map(|c| c.emb_sim).collect();
    let mu = logits.iter().sum::<f64>() / (n.max(1) as f64);
    let var = logits
        .iter()
        .map(|x| (x - mu) * (x - mu))
        .sum::<f64>()
        / (n.max(1) as f64);
    let sd = var.sqrt() + 1e-6;

    let mut order_l: Vec<usize> = (0..n).collect();
    order_l.sort_by(|&a, &b| logits[b].total_cmp(&logits[a]));
    let mut rank_l = vec![0.0f64; n];
    for (r, &idx) in order_l.iter().enumerate() {
        rank_l[idx] = r as f64;
    }

    let mut matrix = Vec::with_capacity(n);
    let mut repos = Vec::with_capacity(n);
    let mut bound_idx = None;
    for (i, c) in cands.iter().enumerate() {
        if c.is_bound {
            bound_idx = Some(i);
        }
        repos.push(c.repo_slug.clone());
        let other_e = if n > 1 {
            sims.iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, &v)| v)
                .fold(f64::NEG_INFINITY, f64::max)
        } else {
            0.0
        };
        let other_l = if n > 1 {
            logits
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, &v)| v)
                .fold(f64::NEG_INFINITY, f64::max)
        } else {
            0.0
        };
        let same_repo = if !asker_repo.is_empty() && c.repo_slug == asker_repo {
            1.0
        } else {
            0.0
        };
        matrix.push(vec![
            logits[i],
            (logits[i] - mu) / sd,
            logits[i] - other_l,
            sims[i],
            sims[i] - other_e,
            rank_l[i].ln_1p(),
            (i as f64).ln_1p(),
            if c.is_bound { 1.0 } else { 0.0 },
            same_repo,
        ]);
    }

    let mf = msg_features(question, 0, false);
    score_matrices(
        model,
        &matrix,
        &logits,
        &sims,
        &repos,
        asker_repo,
        bound_idx,
        &mf,
    )
}

pub fn features_to_json(res: &ScoreResult) -> Value {
    json!({
        "p1": res.p1,
        "deicticBlocked": res.deictic_blocked,
        "stageB": res.stage_b_features,
    })
}
