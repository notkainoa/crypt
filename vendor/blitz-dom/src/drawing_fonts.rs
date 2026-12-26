//! Font selection for SVG drawings, keeping loaded face data and fallback lookups within per-drawing limits.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use usvg::fontdb::{self, Database, ID};

/// Maximum total file bytes across distinct font faces loaded for one drawing.
pub const MAX_FONT_BYTES: usize = 300 * 1024 * 1024;
/// Maximum number of full-database fallback searches in one drawing.
pub const MAX_FALLBACK_SEARCHES: usize = 64;

/// Per-drawing font usage recorded by the resolver.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub faces: usize,
    pub bytes: usize,
    pub searches: usize,
}

struct State {
    used: Vec<ID>,
    used_set: HashSet<ID>,
    sizes: HashMap<ID, usize>,
    bytes: usize,
    missing: HashSet<char>,
    searches: usize,
    max_bytes: usize,
    max_searches: usize,
}

impl State {
    fn new(max_bytes: usize, max_searches: usize) -> Self {
        Self {
            used: Vec::new(),
            used_set: HashSet::new(),
            sizes: HashMap::new(),
            bytes: 0,
            missing: HashSet::new(),
            searches: 0,
            max_bytes,
            max_searches,
        }
    }

    fn face_bytes(&mut self, db: &Database, id: ID) -> usize {
        *self
            .sizes
            .entry(id)
            .or_insert_with(|| db.with_face_data(id, |data, _| data.len()).unwrap_or(0))
    }

    fn admit(&mut self, db: &Database, id: ID) -> bool {
        if self.used_set.contains(&id) {
            return true;
        }
        let size = self.face_bytes(db, id);
        if self.bytes.saturating_add(size) > self.max_bytes {
            return false;
        }
        self.bytes += size;
        self.used.push(id);
        self.used_set.insert(id);
        true
    }
}

fn to_db_style(style: usvg::FontStyle) -> fontdb::Style {
    match style {
        usvg::FontStyle::Normal => fontdb::Style::Normal,
        usvg::FontStyle::Italic => fontdb::Style::Italic,
        usvg::FontStyle::Oblique => fontdb::Style::Oblique,
    }
}

fn closest_used(used: &[ID], target_weight: u16, target_style: fontdb::Style, db: &Database) -> Option<ID> {
    let slant_rank = |have: fontdb::Style, want: fontdb::Style| -> u8 {
        if have == want {
            0
        } else if matches!(have, fontdb::Style::Italic | fontdb::Style::Oblique)
            && matches!(want, fontdb::Style::Italic | fontdb::Style::Oblique)
        {
            1
        } else {
            2
        }
    };
    used.iter()
        .copied()
        .min_by_key(|&id| match db.face(id) {
            Some(face) => (
                slant_rank(face.style, target_style),
                face.weight.0.abs_diff(target_weight),
            ),
            None => (u8::MAX, u16::MAX),
        })
        .or_else(|| used.first().copied())
}

fn has_char(db: &Database, id: ID, c: char) -> bool {
    db.with_face_data(id, |data, face_index| {
        let font = skrifa::FontRef::from_index(data, face_index).ok()?;
        skrifa::charmap::Charmap::new(&font).map(c)
    })
    .flatten()
    .is_some()
}

/// Whether any installed system font has a glyph for `c`.
pub fn system_has_char(c: char) -> bool {
    let db = &*crate::util::FONT_DB;
    db.faces().any(|face| has_char(db, face.id, c))
}

fn resolver_with(max_bytes: usize, max_searches: usize) -> (usvg::FontResolver<'static>, Arc<Mutex<State>>) {
    let state = Arc::new(Mutex::new(State::new(max_bytes, max_searches)));
    let default_select = usvg::FontResolver::default_font_selector();
    let default_fallback = usvg::FontResolver::default_fallback_selector();

    let font_state = Arc::clone(&state);
    let select_font: usvg::FontSelectionFn<'static> = Box::new(move |font, db| {
        let chosen = default_select(font, db)?;
        let mut state = font_state.lock().unwrap_or_else(|e| e.into_inner());
        if state.admit(db, chosen) {
            return Some(chosen);
        }
        closest_used(&state.used, font.weight(), to_db_style(font.style()), db)
    });

    let fallback_state = Arc::clone(&state);
    let select_fallback: usvg::FallbackSelectionFn<'static> = Box::new(move |c, exclude_fonts, db| {
        if exclude_fonts.is_empty() {
            return None;
        }
        let mut state = fallback_state.lock().unwrap_or_else(|e| e.into_inner());
        if state.missing.contains(&c) {
            return None;
        }
        for &id in &state.used {
            if !exclude_fonts.contains(&id) && has_char(db, id, c) {
                return Some(id);
            }
        }
        if state.searches >= state.max_searches || state.bytes >= state.max_bytes {
            return None;
        }
        state.searches += 1;
        let Some(chosen) = default_fallback(c, exclude_fonts, db) else {
            state.missing.insert(c);
            return None;
        };
        if state.admit(db, chosen) {
            Some(chosen)
        } else {
            None
        }
    });

    (
        usvg::FontResolver {
            select_font,
            select_fallback,
        },
        state,
    )
}

/// Builds a per-drawing `FontResolver` using the default byte and fallback-search ceilings.
pub(crate) fn resolver() -> usvg::FontResolver<'static> {
    resolver_with(MAX_FONT_BYTES, MAX_FALLBACK_SEARCHES).0
}

/// Parses an SVG with explicit font-byte and fallback-search limits and returns its font usage.
pub fn parse_with_limits(source: &[u8], max_bytes: usize, max_searches: usize) -> Result<Usage, String> {
    let (font_resolver, state) = resolver_with(max_bytes, max_searches);
    let options = usvg::Options {
        fontdb: Arc::clone(&*crate::util::FONT_DB),
        font_resolver,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    crate::node::SvgImageData::from_data(source, &options).map_err(|e| e.to_string())?;
    let state = state.lock().unwrap_or_else(|e| e.into_inner());
    Ok(Usage {
        faces: state.used.len(),
        bytes: state.bytes,
        searches: state.searches,
    })
}
