//! Fontconfig database caching, custom font registration, and mapped-font tracking.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use waywi_core::error::{Error, Result};

use super::engine::TextEngine;

const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn shared_system_font_db() -> fontdb::Database {
    static SYSTEM_FONT_DB: OnceLock<fontdb::Database> = OnceLock::new();
    SYSTEM_FONT_DB
        .get_or_init(|| {
            let mut db = fontdb::Database::new();
            db.load_system_fonts();
            db
        })
        .clone()
}

pub(super) fn mapped_font_file_count_db(db: &fontdb::Database) -> usize {
    let mut paths: HashSet<&Path> = HashSet::new();
    for face in db.faces() {
        if let fontdb::Source::SharedFile(path, _) = &face.source {
            paths.insert(path.as_path());
        }
    }
    paths.len()
}

pub(super) fn exceeds_mapped_font_limit_db(db: &fontdb::Database, limit: usize) -> bool {
    if limit == 0 {
        return false;
    }
    let shared_faces = db
        .faces()
        .filter(|face| matches!(face.source, fontdb::Source::SharedFile(..)))
        .count();
    if shared_faces <= limit {
        return false;
    }
    mapped_font_file_count_db(db) > limit
}

impl TextEngine {
    pub(super) fn build_font_system(
        locale: String,
        load_system_fonts: bool,
        custom_fonts: &[Arc<dyn AsRef<[u8]> + Send + Sync>],
    ) -> cosmic_text::FontSystem {
        let mut db = if load_system_fonts {
            shared_system_font_db()
        } else {
            fontdb::Database::new()
        };
        for bytes in custom_fonts {
            db.load_font_source(fontdb::Source::Binary(Arc::clone(bytes)));
        }
        cosmic_text::FontSystem::new_with_locale_and_db(locale, db)
    }

    pub(super) fn rebuild_font_system(&mut self) {
        // Cloning `SYSTEM_FONT_DB` preserves deterministic `fontdb::ID` slotmap keys while
        // resetting every face source back to unmapped `Source::File`, dropping all `Arc<Mmap>`s.
        self.font_system = Self::build_font_system(
            self.locale.clone(),
            self.load_system_fonts,
            &self.custom_fonts,
        );
        self.seen_font_ids.clear();
        self.font_system_bloated = false;
        self.bloated_at_frame = 0;
    }

    /// Registers custom font bytes (TTF/OTF/TTC/WOFF) into the active `FontSystem` and retains
    /// them across `trim()` / fallback-storm rebuilds. Returns the number of loaded font faces.
    pub fn load_font_source(&mut self, bytes: Arc<dyn AsRef<[u8]> + Send + Sync>) -> Result<usize> {
        if (*bytes).as_ref().is_empty() {
            return Err(Error::asset_decode("font data is empty".to_owned()));
        }
        let before = self.font_system.db().len();
        self.font_system
            .db_mut()
            .load_font_source(fontdb::Source::Binary(Arc::clone(&bytes)));
        let added = self.font_system.db().len().saturating_sub(before);
        if added == 0 {
            return Err(Error::asset_decode(
                "no valid font faces found in provided font bytes".to_owned(),
            ));
        }
        self.custom_fonts.push(bytes);
        self.custom_font_revision = self.custom_font_revision.wrapping_add(1);
        self.buffer_cache.clear();
        self.swash_cache = cosmic_text::SwashCache::new();
        Ok(added)
    }

    /// Reads a bounded font file from disk and registers its faces into the active `FontSystem`.
    ///
    /// # Blocking
    ///
    /// Performs synchronous filesystem metadata and read I/O.
    pub fn load_font_file(&mut self, path: &Path) -> Result<usize> {
        let meta = std::fs::metadata(path)?;
        if meta.len() > MAX_FONT_FILE_BYTES {
            return Err(Error::asset_decode(format!(
                "font file {} exceeds max size ({} > {} bytes)",
                path.display(),
                meta.len(),
                MAX_FONT_FILE_BYTES
            )));
        }
        let bytes = std::fs::read(path)?;
        self.load_font_source(Arc::new(bytes))
    }

    pub(super) fn has_mapped_fonts(&self) -> bool {
        self.font_system
            .db()
            .faces()
            .any(|face| matches!(face.source, fontdb::Source::SharedFile(..)))
    }

    #[cfg(test)]
    pub(super) fn mapped_font_file_count(&self) -> usize {
        mapped_font_file_count_db(self.font_system.db())
    }
}
