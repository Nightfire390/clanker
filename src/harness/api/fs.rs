//! `h.api.fs`: opt-in, root-confined file access for configs.
//!
//! Off by default: every call raises until the config runs
//! `h.api.fs.allow{ roots = {"~/notes"}, write = false }`. Paths are
//! canonicalised (symlinks resolved) and must stay inside a root, so `..`
//! and symlinks cannot escape. Writing needs `write = true`. There is no
//! way to execute anything. Clanker itself never gives the model file
//! access: a config decides, typically by defining its own tools with
//! `h.api.tool.define` on top of these functions.

use crate::harness::vm::{ctx, opt, rt_err};
use mlua::{Lua, Table};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    pub roots: Vec<PathBuf>,
    pub write: bool,
}

const DEFAULT_MAX_READ: usize = 1024 * 1024;
const MAX_WALK: usize = 100_000;
const MAX_DEPTH: usize = 32;

fn policy(lua: &Lua) -> mlua::Result<Policy> {
    let (_, reg) = ctx(lua)?;
    reg.fs.borrow().clone().ok_or_else(|| {
        rt_err("file access is off: the config must call h.api.fs.allow{ roots = {...} } first")
    })
}

fn expand(lua: &Lua, p: &str) -> mlua::Result<PathBuf> {
    let (host, _) = ctx(lua)?;
    if p == "~" || p.starts_with("~/") {
        let home = (host.opts.env)("HOME").ok_or_else(|| rt_err("fs: HOME is not set"))?;
        return Ok(PathBuf::from(home).join(p.trim_start_matches('~').trim_start_matches('/')));
    }
    let pb = PathBuf::from(p);
    Ok(if pb.is_absolute() {
        pb
    } else {
        host.opts.config_dir.join(pb)
    })
}

fn inside(p: &Path, pol: &Policy) -> bool {
    pol.roots.iter().any(|r| p.starts_with(r))
}

/// Canonicalise `p` or, if it does not exist yet, canonicalise its nearest
/// existing ancestor and re-append the remaining components.
fn canonical_best_effort(p: &Path) -> PathBuf {
    if let Ok(c) = p.canonicalize() {
        return c;
    }
    let mut anc = p.to_path_buf();
    let mut rest = vec![];
    while let Some(name) = anc.file_name() {
        rest.push(name.to_os_string());
        if !anc.pop() {
            return p.to_path_buf();
        }
        if let Ok(mut c) = anc.canonicalize() {
            for r in rest.into_iter().rev() {
                c.push(r);
            }
            return c;
        }
    }
    p.to_path_buf()
}

/// Hard-blocked secret locations that `h.api.fs` can never access, regardless
/// of what roots a config allows: `<data_dir>/auth/` and `<config_dir>/secrets.toml`.
fn protected_paths(host: &crate::harness::host::Host) -> (PathBuf, PathBuf) {
    let auth_dir = canonical_best_effort(&crate::auth::auth_dir(&host.opts.data_dir));
    let secrets_toml = canonical_best_effort(&host.opts.config_dir.join("secrets.toml"));
    (auth_dir, secrets_toml)
}

fn is_protected(p: &Path, auth_dir: &Path, secrets_toml: &Path) -> bool {
    p == auth_dir || p.starts_with(auth_dir) || p == secrets_toml
}

/// Resolve `path` (relative paths are relative to the first root) to a
/// canonical path inside a root. A path that does not exist yet resolves
/// through its nearest existing ancestor; its remaining components must be
/// plain names (no `..`).
fn resolve(lua: &Lua, pol: &Policy, path: &str) -> mlua::Result<PathBuf> {
    if path.contains('\0') {
        return Err(rt_err("fs: invalid path"));
    }
    let raw = if path.starts_with('~') || Path::new(path).is_absolute() {
        expand(lua, path)?
    } else {
        pol.roots
            .first()
            .ok_or_else(|| rt_err("fs: no roots"))?
            .join(path)
    };
    let mut existing = raw.clone();
    let mut rest: Vec<std::ffi::OsString> = vec![];
    let canon = loop {
        match existing.canonicalize() {
            Ok(c) => break c,
            Err(_) => {
                let name = existing
                    .file_name()
                    .ok_or_else(|| rt_err(format!("fs: cannot resolve '{path}'")))?
                    .to_os_string();
                rest.push(name);
                if !existing.pop() {
                    return Err(rt_err(format!("fs: cannot resolve '{path}'")));
                }
            }
        }
    };
    let mut out = canon;
    for c in rest.iter().rev() {
        match Path::new(c).components().next() {
            Some(Component::Normal(_)) => out.push(c),
            _ => return Err(rt_err(format!("fs: '{path}' is not a plain path"))),
        }
    }
    if !inside(&out, pol) {
        return Err(rt_err(format!(
            "fs: '{path}' is outside the allowed roots ({})",
            pol.roots
                .iter()
                .map(|r| r.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let (host, _) = ctx(lua)?;
    let (auth_dir, secrets_toml) = protected_paths(&host);
    if is_protected(&out, &auth_dir, &secrets_toml) {
        return Err(rt_err(format!(
            "fs: '{path}' is inside a protected secret location and cannot be accessed"
        )));
    }
    Ok(out)
}

fn io(path: &Path, e: std::io::Error) -> mlua::Error {
    rt_err(format!("fs: {}: {e}", path.display()))
}

fn kind(m: &std::fs::Metadata) -> &'static str {
    let t = m.file_type();
    if t.is_symlink() {
        "symlink"
    } else if t.is_dir() {
        "dir"
    } else if t.is_file() {
        "file"
    } else {
        "other"
    }
}

/// `*` (within a path segment), `**` (any depth) and `?` against a `/` path.
pub fn glob_match(pat: &str, s: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        if p.is_empty() {
            return s.is_empty();
        }
        if p.starts_with(b"**") {
            let rest = p[2..].strip_prefix(b"/").unwrap_or(&p[2..]);
            if rest.is_empty() {
                return true;
            }
            return (0..=s.len()).any(|i| (i == 0 || s[i - 1] == b'/') && go(rest, &s[i..]))
                || go(&p[2..], s);
        }
        match p[0] {
            b'*' => (0..=s.len())
                .take_while(|&i| i == 0 || s[i - 1] != b'/')
                .any(|i| go(&p[1..], &s[i..])),
            b'?' => !s.is_empty() && s[0] != b'/' && go(&p[1..], &s[1..]),
            c => !s.is_empty() && s[0] == c && go(&p[1..], &s[1..]),
        }
    }
    go(pat.as_bytes(), s.as_bytes())
}

/// Files under `dir` (not following symlinks), as (absolute, relative) paths.
fn walk(dir: &Path, auth_dir: &Path, secrets_toml: &Path) -> Vec<(PathBuf, String)> {
    let mut out = vec![];
    let mut stack = vec![(dir.to_path_buf(), String::new(), 0usize)];
    let mut seen = 0usize;
    while let Some((d, rel, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries.into_iter().rev() {
            seen += 1;
            if seen > MAX_WALK {
                return out;
            }
            let Ok(m) = e
                .metadata()
                .or_else(|_| std::fs::symlink_metadata(e.path()))
            else {
                continue;
            };
            let name = e.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let ft = std::fs::symlink_metadata(e.path()).map(|m| m.file_type());
            if ft.as_ref().is_ok_and(|t| t.is_symlink()) {
                continue;
            }
            let ep = canonical_best_effort(&e.path());
            if is_protected(&ep, auth_dir, secrets_toml) {
                continue;
            }
            if m.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((e.path(), r, depth + 1));
                }
            } else if m.is_file() {
                out.push((e.path(), r));
            }
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

pub fn install(lua: &Lua, api: &Table) -> mlua::Result<()> {
    let t = lua.create_table()?;
    t.set(
        "allow",
        lua.create_function(|lua, o: Table| {
            let (_, reg) = ctx(lua)?;
            let roots: Vec<String> = opt(&o, "roots")?
                .ok_or_else(|| rt_err("fs.allow: roots = { \"~/notes\", ... } is required"))?;
            if roots.is_empty() {
                return Err(rt_err("fs.allow: roots must not be empty"));
            }
            let mut canon = vec![];
            for r in roots {
                let p = expand(lua, &r)?;
                let c = p
                    .canonicalize()
                    .map_err(|e| rt_err(format!("fs.allow: root '{r}': {e}")))?;
                if !c.is_dir() {
                    return Err(rt_err(format!("fs.allow: root '{r}' is not a directory")));
                }
                if c.parent().is_none() {
                    return Err(rt_err("fs.allow: the filesystem root cannot be a root"));
                }
                canon.push(c);
            }
            let write: bool = opt(&o, "write")?.unwrap_or(false);
            *reg.fs.borrow_mut() = Some(Policy {
                roots: canon,
                write,
            });
            Ok(())
        })?,
    )?;
    t.set(
        "allowed",
        lua.create_function(|lua, ()| {
            let (_, reg) = ctx(lua)?;
            let p = reg.fs.borrow().clone();
            match p {
                None => Ok(None),
                Some(p) => {
                    let t = lua.create_table()?;
                    let roots: Vec<String> =
                        p.roots.iter().map(|r| r.display().to_string()).collect();
                    t.set("roots", roots)?;
                    t.set("write", p.write)?;
                    Ok(Some(t))
                }
            }
        })?,
    )?;
    t.set(
        "read",
        lua.create_function(|lua, (path, o): (String, Option<Table>)| {
            let pol = policy(lua)?;
            let p = resolve(lua, &pol, &path)?;
            let max: usize = match &o {
                Some(o) => opt(o, "max_bytes")?.unwrap_or(DEFAULT_MAX_READ),
                None => DEFAULT_MAX_READ,
            };
            let m = std::fs::metadata(&p).map_err(|e| io(&p, e))?;
            if !m.is_file() {
                return Err(rt_err(format!("fs: {} is not a file", p.display())));
            }
            use std::io::Read;
            let f = std::fs::File::open(&p).map_err(|e| io(&p, e))?;
            let mut buf = Vec::with_capacity((m.len() as usize).min(max));
            f.take(max as u64)
                .read_to_end(&mut buf)
                .map_err(|e| io(&p, e))?;
            let truncated = (m.len() as usize) > buf.len();
            Ok((
                lua.create_string(String::from_utf8_lossy(&buf).as_bytes())?,
                truncated,
            ))
        })?,
    )?;
    t.set(
        "stat",
        lua.create_function(|lua, path: String| {
            let pol = policy(lua)?;
            let p = resolve(lua, &pol, &path)?;
            let Ok(m) = std::fs::metadata(&p) else {
                return Ok(None);
            };
            let t = lua.create_table()?;
            t.set("path", p.display().to_string())?;
            t.set("type", kind(&m))?;
            t.set("size", m.len())?;
            if let Ok(Ok(d)) = m
                .modified()
                .map(|t| t.duration_since(std::time::UNIX_EPOCH))
            {
                t.set("modified", d.as_secs_f64())?;
            }
            Ok(Some(t))
        })?,
    )?;
    t.set(
        "list",
        lua.create_function(|lua, path: Option<String>| {
            let pol = policy(lua)?;
            let p = resolve(lua, &pol, path.as_deref().unwrap_or("."))?;
            let rd = std::fs::read_dir(&p).map_err(|e| io(&p, e))?;
            let mut v: Vec<_> = rd.flatten().collect();
            v.sort_by_key(|e| e.file_name());
            let (host, _) = ctx(lua)?;
            let (auth_dir, secrets_toml) = protected_paths(&host);
            let out = lua.create_table()?;
            let mut idx = 0;
            for e in v.iter() {
                let ep = canonical_best_effort(&e.path());
                if is_protected(&ep, &auth_dir, &secrets_toml) {
                    continue;
                }
                let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                    continue;
                };
                idx += 1;
                let t = lua.create_table()?;
                t.set("name", e.file_name().to_string_lossy().into_owned())?;
                t.set("path", e.path().display().to_string())?;
                t.set("type", kind(&m))?;
                t.set("size", m.len())?;
                out.set(idx, t)?;
            }
            Ok(out)
        })?,
    )?;
    t.set(
        "glob",
        lua.create_function(|lua, (pattern, o): (String, Option<Table>)| {
            let pol = policy(lua)?;
            let (dir, max) = match &o {
                Some(o) => (
                    opt::<String>(o, "path")?,
                    opt::<usize>(o, "max")?.unwrap_or(1000),
                ),
                None => (None, 1000),
            };
            let base = resolve(lua, &pol, dir.as_deref().unwrap_or("."))?;
            let (host, _) = ctx(lua)?;
            let (auth_dir, secrets_toml) = protected_paths(&host);
            let out = lua.create_table()?;
            let mut n = 0;
            for (abs, rel) in walk(&base, &auth_dir, &secrets_toml) {
                if glob_match(&pattern, &rel) {
                    n += 1;
                    out.set(n, abs.display().to_string())?;
                    if n >= max {
                        break;
                    }
                }
            }
            Ok(out)
        })?,
    )?;
    t.set(
        "search",
        lua.create_function(|lua, (query, o): (String, Option<Table>)| {
            let pol = policy(lua)?;
            let get = |k: &str| -> mlua::Result<Option<LVal>> {
                match &o {
                    Some(o) => opt(o, k),
                    None => Ok(None),
                }
            };
            type LVal = mlua::Value;
            let dir: Option<String> = match get("path")? {
                Some(mlua::Value::String(s)) => Some(s.to_string_lossy()),
                _ => None,
            };
            let glob: Option<String> = match get("glob")? {
                Some(mlua::Value::String(s)) => Some(s.to_string_lossy()),
                _ => None,
            };
            let ic = matches!(get("ignore_case")?, Some(mlua::Value::Boolean(true)));
            let max = match get("max_results")? {
                Some(mlua::Value::Integer(n)) => n.max(1) as usize,
                _ => 100,
            };
            let max_file = match get("max_file_bytes")? {
                Some(mlua::Value::Integer(n)) => n.max(1) as usize,
                _ => DEFAULT_MAX_READ,
            };
            if query.is_empty() {
                return Err(rt_err("fs.search: empty query"));
            }
            let q = if ic {
                query.to_lowercase()
            } else {
                query.clone()
            };
            let base = resolve(lua, &pol, dir.as_deref().unwrap_or("."))?;
            let (host, _) = ctx(lua)?;
            let (auth_dir, secrets_toml) = protected_paths(&host);
            let files = if base.is_file() {
                vec![(base.clone(), String::new())]
            } else {
                walk(&base, &auth_dir, &secrets_toml)
            };
            let out = lua.create_table()?;
            let mut n = 0;
            'files: for (abs, rel) in files {
                if glob.as_deref().is_some_and(|g| !glob_match(g, &rel)) {
                    continue;
                }
                if std::fs::metadata(&abs)
                    .map(|m| m.len() as usize > max_file)
                    .unwrap_or(true)
                {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&abs) else {
                    continue;
                };
                if bytes.contains(&0) {
                    continue; // binary
                }
                let text = String::from_utf8_lossy(&bytes);
                for (i, line) in text.lines().enumerate() {
                    let hit = if ic {
                        line.to_lowercase().contains(&q)
                    } else {
                        line.contains(&q)
                    };
                    if hit {
                        n += 1;
                        let t = lua.create_table()?;
                        t.set("path", abs.display().to_string())?;
                        t.set("line", i + 1)?;
                        t.set("text", line.chars().take(400).collect::<String>())?;
                        out.set(n, t)?;
                        if n >= max {
                            break 'files;
                        }
                    }
                }
            }
            Ok(out)
        })?,
    )?;
    let writer = |append: bool| {
        move |lua: &Lua, (path, content): (String, mlua::String)| -> mlua::Result<usize> {
            let pol = policy(lua)?;
            if !pol.write {
                return Err(rt_err(
                    "fs: writing is off (h.api.fs.allow{ roots = ..., write = true } enables it)",
                ));
            }
            let p = resolve(lua, &pol, &path)?;
            if p.is_dir() {
                return Err(rt_err(format!("fs: {} is a directory", p.display())));
            }
            let bytes = content.as_bytes();
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .append(append)
                .truncate(!append)
                .open(&p)
                .map_err(|e| io(&p, e))?;
            f.write_all(&bytes).map_err(|e| io(&p, e))?;
            Ok(bytes.len())
        }
    };
    t.set("write", lua.create_function(writer(false))?)?;
    t.set("append", lua.create_function(writer(true))?)?;
    t.set(
        "mkdir",
        lua.create_function(|lua, path: String| {
            let pol = policy(lua)?;
            if !pol.write {
                return Err(rt_err(
                    "fs: writing is off (h.api.fs.allow{ roots = ..., write = true } enables it)",
                ));
            }
            let p = resolve(lua, &pol, &path)?;
            std::fs::create_dir_all(&p).map_err(|e| io(&p, e))?;
            Ok(p.display().to_string())
        })?,
    )?;
    api.set("fs", t)
}

#[cfg(test)]
mod tests {
    use super::glob_match;

    #[test]
    fn globs() {
        assert!(glob_match("*.md", "a.md"));
        assert!(!glob_match("*.md", "d/a.md"));
        assert!(glob_match("**/*.md", "d/e/a.md"));
        assert!(glob_match("**/*.md", "a.md"));
        assert!(glob_match("d/?.txt", "d/a.txt"));
        assert!(!glob_match("d/?.txt", "d/ab.txt"));
        assert!(glob_match("**", "x/y"));
    }
}
