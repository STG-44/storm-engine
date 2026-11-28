//! Explicit, case-insensitive access to one installed game directory.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};
use storm_formats::texture::Texture;
use storm_render::texture_paths::TexturePaths;

#[derive(Clone)]
pub struct GameDirectory {
    root: PathBuf,
}
impl GameDirectory {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root
            .as_ref()
            .canonicalize()
            .context("open game directory")?;
        ensure!(root.is_dir(), "game directory is not a directory");
        Ok(Self { root })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn resolve(&self, name: &str) -> Result<PathBuf> {
        self.resolve_optional(name)?
            .with_context(|| format!("game path not found: {name}"))
    }
    pub(crate) fn resolve_optional(&self, name: &str) -> Result<Option<PathBuf>> {
        ensure!(
            !name.is_empty()
                && name.len() <= 1024
                && name.is_ascii()
                && !name.bytes().any(|b| b.is_ascii_control() || b == b':'),
            "invalid game-relative path: {name:?}"
        );
        let normalized = name.replace('\\', "/");
        ensure!(!normalized.starts_with('/'), "absolute game path: {name}");
        let mut current = self.root.clone();
        for part in normalized.split('/') {
            ensure!(
                !part.is_empty() && part != "..",
                "invalid game path component: {name}"
            );
            if part == "." {
                continue;
            }
            let Some(found) = find_child(&current, part, name)? else {
                return Ok(None);
            };
            current = self.within_root(&found, name)?;
        }
        Ok(Some(current))
    }

    pub(crate) fn folder(&self, name: &str, create: bool) -> Result<bool> {
        let normalized = name.replace('\\', "/");
        let relative = normalized.trim_end_matches('/');
        ensure!(
            !relative.is_empty()
                && name.len() <= 1024
                && !relative.chars().any(char::is_control)
                && relative.split('/').all(|part| {
                    !part.is_empty()
                        && !part.contains([':', '*', '?', '"', '<', '>', '|'])
                        && !part.ends_with(['.', ' '])
                }),
            "invalid game folder path: {name:?}"
        );

        let mut current = self.root.clone();
        for part in relative.split('/') {
            let path = match find_child(&current, part, name)? {
                Some(path) => path,
                None if create => {
                    let path = current.join(part);
                    match fs::create_dir(&path) {
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(error) => {
                            return Err(error).with_context(|| format!("create folder {name}"));
                        }
                    }
                    path
                }
                None => return Ok(false),
            };
            current = self.within_root(&path, name)?;
            if !current.is_dir() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn within_root(&self, path: &Path, name: &str) -> Result<PathBuf> {
        let resolved = path
            .canonicalize()
            .with_context(|| format!("resolve game path {name}"))?;
        ensure!(
            resolved.starts_with(&self.root),
            "game path escapes root: {name}"
        );
        Ok(resolved)
    }

    pub fn directory(&self, name: &str) -> Result<Self> {
        let path = self.resolve(name)?;
        ensure!(path.is_dir(), "game path is not a directory: {name}");
        Ok(Self { root: path })
    }
    pub fn read(&self, name: &str, limit: usize) -> Result<Vec<u8>> {
        let path = self.resolve(name)?;
        Self::read_file(path, name, limit)
    }
    pub(crate) fn read_optional(&self, name: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        self.resolve_optional(name)?
            .map(|path| Self::read_file(path, name, limit))
            .transpose()
    }
    pub(crate) fn load_texture(&self, paths: &TexturePaths, name: &str) -> Result<Option<Texture>> {
        for candidate in paths.candidates(name)? {
            let path = format!("RESOURCE/Textures/{}", candidate.file);
            if let Some(bytes) = self.read_optional(&path, 16 * 1024 * 1024)?
                && let Ok(texture) = Texture::read(&bytes)
            {
                return Ok(Some(texture));
            }
        }
        Ok(None)
    }
    fn read_file(path: PathBuf, name: &str, limit: usize) -> Result<Vec<u8>> {
        let file = File::open(path).with_context(|| format!("open game file {name}"))?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() <= limit as u64,
            "game file is not regular or exceeds {limit} bytes: {name}"
        );
        let mut bytes = Vec::new();
        file.take((limit as u64).saturating_add(1))
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= limit, "game file byte budget: {name}");
        Ok(bytes)
    }
}

fn find_child(folder: &Path, part: &str, name: &str) -> Result<Option<PathBuf>> {
    let folded = (!part.is_ascii()).then(|| part.to_lowercase());
    let mut found = None;
    for (count, entry) in fs::read_dir(folder)
        .with_context(|| format!("read game path {name}"))?
        .enumerate()
    {
        ensure!(count < 65536, "game directory entry budget: {name}");
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(|file| {
            file.eq_ignore_ascii_case(part)
                || folded
                    .as_ref()
                    .is_some_and(|part| file.to_lowercase() == *part)
        }) {
            ensure!(found.is_none(), "ambiguous game path: {name}");
            found = Some(entry.path());
        }
    }
    if folded.is_some() && found.is_none() {
        // Let the host filesystem match equivalent Unicode spellings when it
        // normalizes filenames on lookup.
        let candidate = folder.join(part);
        if candidate.symlink_metadata().is_ok() {
            found = Some(candidate);
        }
    }
    Ok(found)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptEncoding {
    Utf8,
    Windows1251,
}
impl ScriptEncoding {
    pub fn decode(self, bytes: &[u8]) -> Result<String> {
        // UTF-8 BOM is meaningful independently of the configured legacy page.
        let text = if let Some(text) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
            std::str::from_utf8(text)
                .context("UTF-8 BOM script")?
                .to_owned()
        } else {
            match self {
                Self::Utf8 => std::str::from_utf8(bytes)
                    .context("UTF-8 script; select its original code page")?
                    .to_owned(),
                Self::Windows1251 => {
                    let (text, errors) =
                        encoding_rs::WINDOWS_1251.decode_without_bom_handling(bytes);
                    ensure!(!errors, "invalid Windows-1251 script text");
                    text.into_owned()
                }
            }
        };
        ensure!(!text.contains('\0'), "NUL in script text");
        Ok(text)
    }
}

pub struct GameSource {
    pub directory: GameDirectory,
    pub encoding: ScriptEncoding,
}
impl storm_script::SourceLoader for GameSource {
    fn load(&mut self, path: &str) -> Result<String> {
        ensure!(path.len() <= 1024, "script source path length limit");
        let folded = path.replace('\\', "/").to_ascii_lowercase();
        if let Some(name) = folded.strip_prefix("storm-engine/") {
            return Ok(crate::shared_headers::source(name)?.to_owned());
        }
        self.encoding
            .decode(
                &self
                    .directory
                    .read(path, storm_script::CompileLimits::game().file_bytes)?,
            )
            .with_context(|| format!("decode script {path}"))
    }
}
