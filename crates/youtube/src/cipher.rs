//! YouTube player JS signature and n-parameter decipher via QuickJS.
//!
//! Two layers: classic pattern extraction (the function bodies with
//! split("")/join("")), plus a generic candidate scan as fallback. When the
//! player is too obfuscated for both, callers fall back to a client variant
//! that returns direct URLs (see client.rs).

use rquickjs::{Context, Runtime};

use crate::ExtractorError;

const RESERVED: &[&str] = &[
    "if", "for", "while", "switch", "function", "return", "catch", "typeof", "new", "else",
    "do", "try", "throw", "delete", "void", "in", "of", "var", "let", "const",
];

const MAX_HELPERS: usize = 32;
const MAX_HELPER_DEPTH: usize = 4;

#[derive(Debug, Clone)]
pub struct JsFunction {
    pub name: String,
    pub source: String,
    pub helpers: Vec<JsFunction>,
}

#[derive(Debug, Clone)]
struct Candidate {
    name: String,
    source: String,
    body: String,
}

fn find_matching_brace(bytes: &[u8], open: usize) -> Option<usize> {
    if bytes.get(open) != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    let mut in_string: Option<u8> = None;
    let mut escape = false;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == q {
                in_string = None;
            }
        } else {
            match b {
                b'"' | b'\'' | b'\x60' => in_string = Some(b),
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Find every "name=function(param){...}" / "name:function(param){...}" definition.
fn scan_functions(js: &str) -> Vec<Candidate> {
    let bytes = js.as_bytes();
    let mut out = Vec::new();
    let mut search = 0usize;
    while let Some(rel) = js[search..].find("function(") {
        let func_kw = search + rel;
        // Backward: optional whitespace, then '=' or ':'.
        let mut b = func_kw;
        while b > 0 && bytes[b - 1].is_ascii_whitespace() {
            b -= 1;
        }
        if b == 0 || (bytes[b - 1] != b'=' && bytes[b - 1] != b':') {
            search = func_kw + "function(".len();
            continue;
        }
        // Backward: name chars.
        let mut name_end = b - 1;
        while name_end > 0 && bytes[name_end - 1].is_ascii_whitespace() {
            name_end -= 1;
        }
        let mut name_start = name_end;
        while name_start > 0 {
            let c = bytes[name_start - 1];
            if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' {
                name_start -= 1;
            } else {
                break;
            }
        }
        if name_start == name_end {
            search = func_kw + "function(".len();
            continue;
        }
        let name = js[name_start..name_end].to_string();
        // Param list and body.
        let paren_open = func_kw + "function".len();
        let Some(paren_close_rel) = js[paren_open..].find(')') else {
            break;
        };
        let paren_close = paren_open + paren_close_rel;
        let param = js[paren_open + 1..paren_close].trim().to_string();
        let after = &js[paren_close + 1..];
        let ws = after.len() - after.trim_start().len();
        let brace = paren_close + 1 + ws;
        if bytes.get(brace) != Some(&b'{') {
            search = func_kw + "function(".len();
            continue;
        }
        let Some(end) = find_matching_brace(bytes, brace) else {
            break;
        };
        let body = js[brace..=end].to_string();
        let source = format!("function({param}){body}");
        out.push(Candidate { name, source, body });
        search = func_kw + "function(".len();
    }
    out
}

fn is_sig_body(body: &str, param: &str) -> bool {
    // Classic: a=a.split("");...a.join("")
    let direct = format!("{param}={param}.split(\"\")");
    let spaced = format!("{param} = {param}.split(\"\")");
    (body.contains(&direct) || body.contains(&spaced))
        && body.contains("join(\"\")")
        && !body.contains("push(\"")
}

fn is_transform_candidate(body: &str) -> bool {
    body.contains(".split(\"\")") && body.contains("join(\"\")")
}

fn extract_param(source: &str) -> String {
    source
        .strip_prefix("function(")
        .and_then(|s| s.split(')').next())
        .unwrap_or("a")
        .trim()
        .to_string()
}

fn called_identifiers(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphabetic() || c == b'_' || c == b'$' {
            let start = i;
            while i < bytes.len() {
                let d = bytes[i];
                if d.is_ascii_alphanumeric() || d == b'_' || d == b'$' {
                    i += 1;
                } else {
                    break;
                }
            }
            let ident = &body[start..i];
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let prev = if start > 0 { Some(bytes[start - 1]) } else { None };
            if j < bytes.len()
                && bytes[j] == b'('
                && prev != Some(b'.')
                && !RESERVED.contains(&ident)
                && ident != "function"
            {
                if !out.iter().any(|x| x == ident) {
                    out.push(ident.to_string());
                }
            }
            continue;
        }
        i += 1;
    }
    out
}

fn harvest_helpers(js: &str, func: &mut JsFunction, depth: usize, budget: &mut usize) {
    if depth >= MAX_HELPER_DEPTH || *budget == 0 {
        return;
    }
    let funcs = scan_functions(js);
    let body = func.source.clone();
    for ident in called_identifiers(&body) {
        if ident == func.name || func.helpers.iter().any(|h| h.name == ident) {
            continue;
        }
        if *budget == 0 {
            break;
        }
        if let Some(def) = funcs.iter().find(|c| c.name == ident) {
            let mut helper = JsFunction {
                name: def.name.clone(),
                source: def.source.clone(),
                helpers: Vec::new(),
            };
            *budget -= 1;
            harvest_helpers(js, &mut helper, depth + 1, budget);
            func.helpers.push(helper);
        }
    }
}

fn prelude_for(func: &JsFunction, seen: &mut Vec<String>, out: &mut String) {
    for h in &func.helpers {
        if !seen.contains(&h.name) {
            seen.push(h.name.clone());
            prelude_for(h, seen, out);
            out.push_str(&format!("var {} = {};\n", h.name, h.source));
        }
    }
}

fn eval_function(func: &JsFunction, input: &str) -> Result<String, ExtractorError> {
    let rt = Runtime::new().map_err(|e| ExtractorError::Js(format!("runtime: {e}")))?;
    let ctx = Context::full(&rt).map_err(|e| ExtractorError::Js(format!("context: {e}")))?;
    let mut prelude = String::new();
    let mut seen = Vec::new();
    prelude_for(func, &mut seen, &mut prelude);
    let script = format!(
        "{prelude}var __mydlm_fn = {};\n__mydlm_fn.apply(null, [__mydlm_input]);\n",
        func.source
    );
    let result: Result<String, String> = ctx.with(|ctx| {
        ctx.globals()
            .set("__mydlm_input", input.to_string())
            .map_err(|e| format!("set input: {e}"))?;
        let value: String = ctx
            .eval(script.as_str())
            .map_err(|e| format!("eval: {e}"))?;
        Ok(value)
    });
    result.map_err(ExtractorError::Js)
}

#[derive(Debug, Clone)]
pub struct SignatureDecipher {
    func: JsFunction,
}

impl SignatureDecipher {
    pub fn from_player_js(js: &str) -> Result<Self, ExtractorError> {
        let candidates = scan_functions(js);
        // Pass 1: classic signature pattern.
        if let Some(c) = candidates.iter().find(|c| is_sig_body(&c.body, &extract_param(&c.source))) {
            let mut func = JsFunction {
                name: c.name.clone(),
                source: c.source.clone(),
                helpers: Vec::new(),
            };
            let mut budget = MAX_HELPERS;
            harvest_helpers(js, &mut func, 0, &mut budget);
            if eval_function(&func, "AAAAAAAAAAAAAAAAAAAAAA").is_ok() {
                return Ok(Self { func });
            }
        }
        // Pass 2: generic candidates that split->join. Verify with a probe.
        for c in &candidates {
            if !is_transform_candidate(&c.body) {
                continue;
            }
            let mut func = JsFunction {
                name: c.name.clone(),
                source: c.source.clone(),
                helpers: Vec::new(),
            };
            let mut budget = MAX_HELPERS;
            harvest_helpers(js, &mut func, 0, &mut budget);
            if let Ok(out) = eval_function(&func, "0123456789abcdefghij") {
                if !out.is_empty() && out != "0123456789abcdefghij" {
                    return Ok(Self { func });
                }
            }
        }
        Err(ExtractorError::Decipher(
            "no signature decipher function matched player JS patterns".into(),
        ))
    }

    pub fn apply(&self, input: &str) -> Result<String, ExtractorError> {
        eval_function(&self.func, input)
    }
}

#[derive(Debug, Clone)]
pub struct NTransform {
    func: JsFunction,
}

impl NTransform {
    pub fn from_player_js(js: &str) -> Result<Self, ExtractorError> {
        let candidates = scan_functions(js);
        let sig_candidate = candidates
            .iter()
            .find(|c| is_sig_body(&c.body, &extract_param(&c.source)))
            .map(|c| c.source.clone());
        // Prefer a candidate whose name is literally "n", then any split/join function.
        let mut ordered: Vec<&Candidate> = candidates
            .iter()
            .filter(|c| {
                Some(&c.source) != sig_candidate.as_ref()
                    && (is_transform_candidate(&c.body) || c.name == "n")
            })
            .collect();
        ordered.sort_by_key(|c| if c.name == "n" { 0 } else { 1 });
        for c in ordered {
            let body_ok = is_transform_candidate(&c.body) || c.name == "n";
            if !body_ok {
                continue;
            }
            let mut func = JsFunction {
                name: c.name.clone(),
                source: c.source.clone(),
                helpers: Vec::new(),
            };
            let mut budget = MAX_HELPERS;
            harvest_helpers(js, &mut func, 0, &mut budget);
            if let Ok(out) = eval_function(&func, "test") {
                if !out.is_empty() && out != "test" {
                    return Ok(Self { func });
                }
            }
        }
        Err(ExtractorError::Decipher(
            "no n-transform function matched player JS patterns".into(),
        ))
    }

    pub fn apply(&self, input: &str) -> Result<String, ExtractorError> {
        eval_function(&self.func, input)
    }
}

/// Parse a signatureCipher payload (url, s, sp) and resolve the signed URL.
pub fn decipher_cipher(payload: &str, player_js: &str) -> Result<String, ExtractorError> {
    let mut url: Option<String> = None;
    let mut sig: Option<String> = None;
    let mut sp = String::from("signature");
    for (k, v) in url::form_urlencoded::parse(payload.as_bytes()) {
        match k.as_ref() {
            "url" => url = Some(v.into_owned()),
            "s" | "sig" => sig = Some(v.into_owned()),
            "sp" => sp = v.into_owned(),
            _ => {}
        }
    }
    let mut resolved = url.ok_or_else(|| ExtractorError::Decipher("cipher payload has no url".into()))?;
    if let Some(s) = sig {
        let d = SignatureDecipher::from_player_js(player_js)?;
        let signed = d.apply(&s)?;
        resolved.push(if resolved.contains('?') { '&' } else { '?' });
        resolved.push_str(&sp);
        resolved.push('=');
        let encoded: String = url::form_urlencoded::byte_serialize(signed.as_bytes()).collect();
        resolved.push_str(&encoded);
    }
    if resolved.contains("n=") || resolved.contains("&n=") || resolved.contains("?n=") {
        if let Ok(fixed) = apply_n_to_url(&resolved, player_js) {
            resolved = fixed;
        }
    }
    Ok(resolved)
}

/// Rewrite the n= parameter of a googlevideo URL using the player's n function.
pub fn apply_n_to_url(url: &str, player_js: &str) -> Result<String, ExtractorError> {
    let qpos = url
        .find('?')
        .ok_or_else(|| ExtractorError::Decipher("url has no query".into()))?;
    let query = &url[qpos + 1..];
    let mut target: Option<(usize, usize)> = None;
    let mut offset = 0usize;
    for part in query.split('&') {
        if let Some(v) = part.strip_prefix("n=") {
            if !v.is_empty() {
                let start = qpos + 1 + offset + 2;
                target = Some((start, start + v.len()));
                break;
            }
        }
        offset += part.len() + 1;
    }
    let Some((start, end)) = target else {
        return Ok(url.to_string());
    };
    let old = &url[start..end];
    let transform = NTransform::from_player_js(player_js)?;
    let new = transform.apply(old)?;
    let mut out = String::with_capacity(url.len() + new.len());
    out.push_str(&url[..start]);
    out.push_str(&new);
    out.push_str(&url[end..]);
    Ok(out)
}

/// Direct helper used by callers that already hold player JS.
pub fn decipher_signature(s: &str, player_js: &str) -> Result<String, ExtractorError> {
    let d = SignatureDecipher::from_player_js(player_js)?;
    d.apply(s)
}
