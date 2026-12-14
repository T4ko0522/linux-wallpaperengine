//! Resolve primary material textures and Particle animation grids.
use super::tex::MipmapRead;
use super::{
    AssetDocument, AssetName, CheckedReader, EffectCommand, EffectPassRoute, ErrorKind,
    InputLimits, MaterialMetadata, MaterialPass, ObjectAssetLinks, ParseError, RawTex,
    RawTexMetadata, ReadBudget, ResolveLocation, ResolvedParticle, SceneAssetGraph,
    SceneAssetSources, SceneResolveError, Tex, TexLimits, TexMetadata, TexSpritesheet,
    TextureFormat,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
    sync::Arc,
};

#[derive(Debug)]
pub struct ParticleSheet {
    pub slot: usize,
    pub children: Vec<u32>,
    /// A default grid records a resolved texture with no spritesheet.
    pub grid: TexSpritesheet,
    /// Format from the same TEX header used to resolve the grid.
    pub format: Option<TextureFormat>,
}

#[derive(Debug, Clone, Copy)]
pub struct TextureResolveLimits {
    pub input: InputLimits,
    pub tex: TexLimits,
    /// Total expanded mipmap bytes retained across distinct textures.
    pub max_decoded_bytes: u64,
}

#[derive(Debug)]
pub struct ResolvedTexture {
    texture: AssetDocument<Tex>,
    sidecar: Option<AssetDocument<TexMetadata>>,
    sidecar_grid: Option<TexSpritesheet>,
}

/// Limits and video policy for the first Scene texture packet.
#[derive(Debug, Clone, Copy)]
pub struct TextureStaging {
    pub embedded_bytes: u64,
    pub wire_bytes: usize,
    pub defer_video: bool,
}

impl TextureStaging {
    pub fn new(embedded_bytes: u64, wire_bytes: usize) -> Self {
        Self {
            embedded_bytes,
            wire_bytes,
            defer_video: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct PreparedImageTextures {
    pub textures: BTreeMap<String, Tex>,
    /// Image primaries with format metadata but no pixels in the first packet.
    pub native_upload_formats: BTreeMap<String, TextureFormat>,
    /// Textures loaded after the first packet. The value marks a required Image primary.
    pub deferred_textures: BTreeMap<String, bool>,
}

impl ResolvedTexture {
    pub fn texture(&self) -> &AssetDocument<Tex> {
        &self.texture
    }

    pub fn sidecar(&self) -> Option<&AssetDocument<TexMetadata>> {
        self.sidecar.as_ref()
    }

    /// Prefer the compiler's frame table, with sidecar geometry for a loose sheet.
    pub fn spritesheet(&self) -> Option<&TexSpritesheet> {
        let animation = self.texture.input.animation.as_ref();
        animation
            .and_then(|animation| animation.compiled_grid())
            .or(self.sidecar_grid.as_ref())
            .or_else(|| animation.map(|animation| &animation.spritesheet))
    }
}

impl SceneAssetGraph {
    /// Count potential sheet rows and the total length of their child paths.
    pub(crate) fn particle_sheet_counts(
        &self,
        checkpoint: impl Fn() -> bool,
    ) -> Option<(usize, usize, usize)> {
        fn count(
            name: Option<&str>,
            children: &[Option<Arc<ResolvedParticle>>],
            depth: usize,
            totals: &mut (usize, usize, usize),
            checkpoint: &impl Fn() -> bool,
        ) -> Option<()> {
            if !checkpoint() {
                return None;
            }
            if name.is_some() {
                if depth == 0 {
                    totals.0 += 1;
                } else {
                    totals.1 += 1;
                    totals.2 += depth;
                }
            }
            for child in children.iter().flatten() {
                count(
                    material_texture(child.material()),
                    child.children(),
                    depth + 1,
                    totals,
                    checkpoint,
                )?;
            }
            Some(())
        }
        let mut totals = (0, 0, 0);
        for links in self.objects() {
            count(
                particle_texture(links),
                links.particle_children(),
                0,
                &mut totals,
                &checkpoint,
            )?;
        }
        Some(totals)
    }

    /// Resolve authored Image and Particle textures, prioritizing Image primaries.
    /// Raw mipmaps and decoded embedded images have independent aggregate limits.
    /// The caller keeps `working` alive until the returned textures are dropped.
    /// On success it holds its original charge plus retained mipmap payloads.
    pub fn load_image_textures(
        &self,
        sources: &mut SceneAssetSources,
        limits: TexLimits,
        staging: TextureStaging,
        budget: &mut ReadBudget<'_>,
        working: &mut crate::Reservation,
    ) -> Result<PreparedImageTextures, SceneResolveError> {
        let mut primary = Vec::new();
        let mut optional = BTreeMap::new();
        let mut particle_definitions = BTreeSet::new();
        let mut particle_materials = BTreeSet::new();
        for (object, links) in self.objects().iter().enumerate() {
            budget.checkpoint(0).map_err(|cause| {
                diagnostic(ResolveLocation::ImageTexture { object }, b"", cause)
            })?;
            let mut materials = particle_material(links).into_iter().collect::<Vec<_>>();
            let mut children = links
                .particle_children()
                .iter()
                .flatten()
                .collect::<Vec<_>>();
            while let Some(child) = children.pop() {
                if !particle_definitions.insert(Arc::as_ptr(child)) {
                    continue;
                }
                materials.extend(child.material());
                children.extend(child.children().iter().flatten());
            }
            let mut add = |name| {
                if let Some(name) = file_texture(name) {
                    optional.entry(name).or_insert(object);
                }
            };
            for material in materials {
                if particle_materials.insert(Arc::as_ptr(material))
                    && let Some(pass) = material.input.passes.first()
                {
                    add_material_textures(pass, &mut add);
                }
            }
            let ObjectAssetLinks::Image { model, effects } = links else {
                continue;
            };
            let Some(image) = self.input().objects[object].image() else {
                continue;
            };
            let material = &model.material().input;
            let Some(pass) = material.passes.first() else {
                continue;
            };
            let patch = image.instance_texture_patch.as_ref();
            let base = pass.textures.first_key_value();
            let instance = patch.and_then(|patch| patch.textures.first_key_value());
            let texture = match (base, instance) {
                (Some(base), Some(instance)) if instance.0 < base.0 => Some(instance),
                _ => base.or(instance),
            };
            if let Some(name) = texture.and_then(|(_, name)| file_texture(name)) {
                primary.push((object, name, true));
            }

            for pass in &material.passes {
                add_material_textures(pass, &mut add);
            }
            if let Some(patch) = patch {
                for (slot, name) in &patch.textures {
                    if !pass.textures.contains_key(slot) {
                        add(name);
                    }
                }
                for (slot, name) in &patch.user_textures {
                    if !pass.user_textures.contains_key(slot) {
                        add(name);
                    }
                }
            }
            for (authored, effect) in image.effects.iter().zip(effects) {
                let mut overrides = authored.passes.iter();
                for (declaration, material) in effect
                    .document()
                    .input
                    .passes
                    .iter()
                    .zip(effect.pass_materials())
                {
                    if let Some(material) = material {
                        for pass in &material.input.passes {
                            add_material_textures(pass, &mut add);
                        }
                        if let Some(pass) = overrides.next() {
                            for name in pass.textures.values().chain(pass.user_textures.values()) {
                                add(name);
                            }
                        }
                    } else if let EffectPassRoute::Command {
                        command: EffectCommand::Copy,
                        source,
                        ..
                    } = &declaration.route
                    {
                        add(source);
                    }
                }
            }
        }
        let mut add_generated = |name| {
            if let Some(name) = file_texture(name) {
                optional.entry(name).or_insert(self.objects().len());
            }
        };
        for material in self.generated_materials() {
            for pass in &material.input.passes {
                add_material_textures(pass, &mut add_generated);
            }
        }
        let optional = optional
            .into_iter()
            .map(|(name, object)| (object, name, false));
        let original_charge = working.bytes();
        let textures = load_texture_candidates(
            sources,
            primary.into_iter().chain(optional),
            limits,
            staging,
            budget,
            working,
        );
        if textures.is_err() {
            working
                .resize(original_charge)
                .expect("reduce texture charge");
        }
        textures
    }

    /// Resolve file-backed Particle grids without reading mipmap payloads.
    pub fn load_particle_sheets(
        &self,
        sources: &mut SceneAssetSources,
        input: InputLimits,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Vec<ParticleSheet>, SceneResolveError> {
        self.resolve_particle_sheets(sources, input, &BTreeMap::new(), budget)
    }

    /// Reuse TEX headers and frame tables already retained for upload.
    pub fn resolve_particle_sheets(
        &self,
        sources: &mut SceneAssetSources,
        input: InputLimits,
        textures: &BTreeMap<String, Tex>,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Vec<ParticleSheet>, SceneResolveError> {
        let mut loader = SheetLoader {
            sources,
            input,
            textures,
            budget,
            cache: BTreeMap::new(),
            sheets: Vec::new(),
        };
        let mut path = Vec::new();
        for (slot, links) in self.objects().iter().enumerate() {
            loader.visit(
                slot,
                &mut path,
                particle_texture(links),
                links.particle_children(),
            )?;
        }
        Ok(loader.sheets)
    }

    /// Resolve one file-backed texture per Particle in authored slot order.
    /// The first material pass and its lowest texture slot match native selection.
    /// Dynamic framebuffer/media textures have no file in these mounts.
    pub fn load_particle_textures(
        &self,
        sources: &mut SceneAssetSources,
        limits: TextureResolveLimits,
        budget: &mut ReadBudget<'_>,
    ) -> Result<Vec<Option<Arc<ResolvedTexture>>>, SceneResolveError> {
        let mut cache = BTreeMap::new();
        let mut remaining = limits.max_decoded_bytes;
        self.objects()
            .iter()
            .enumerate()
            .map(|(object, links)| {
                let location = ResolveLocation::ParticleTexture { object };
                budget
                    .checkpoint(0)
                    .map_err(|cause| diagnostic(location.clone(), b"", cause))?;
                let Some(name) = particle_texture(links) else {
                    return Ok(None);
                };
                if let Some(texture) = cache.get(name) {
                    return Ok(Some(Arc::clone(texture)));
                }
                let tex = TexLimits {
                    max_expanded_bytes: limits.tex.max_expanded_bytes.min(remaining),
                    ..limits.tex
                };
                let texture = Arc::new(load_texture(
                    sources,
                    name,
                    object,
                    limits.input,
                    tex,
                    budget,
                )?);
                let decoded = texture
                    .texture
                    .input
                    .images
                    .iter()
                    .flatten()
                    .map(|mip| mip.data.len() as u64)
                    .sum::<u64>();
                remaining -= decoded;
                cache.insert(name.to_owned(), Arc::clone(&texture));
                Ok(Some(texture))
            })
            .collect()
    }
}

/// Read one supplemental TEX using the same upload formats as the first packet.
pub(crate) fn load_deferred_texture(
    sources: &mut SceneAssetSources,
    name: &str,
    limits: TexLimits,
    embedded_bytes: u64,
    budget: &mut ReadBudget<'_>,
    working: &mut crate::Reservation,
) -> Result<Option<Tex>, SceneResolveError> {
    let path = format!("materials/{name}.tex");
    let error = |cause| {
        diagnostic(
            ResolveLocation::ImageTexture { object: 0 },
            path.as_bytes(),
            cause,
        )
    };
    let asset = AssetName::new(path.as_bytes()).map_err(error)?;
    let metadata_bytes = working.bytes();
    let raw = match sources.inspect(&asset, budget, |reader| {
        RawTex::parse_upload(reader, limits, Some(working))
    }) {
        Ok((_, Some(MipmapRead::Loaded(raw)))) => raw,
        Ok((_, None)) => return Ok(None),
        Ok((_, Some(MipmapRead::PayloadLimit(cause)))) => return Err(error(cause)),
        Err(cause) => return Err(error(cause)),
    };
    let mut texture = raw.validate(budget).map_err(error)?;
    let encoded = texture
        .images
        .iter()
        .flatten()
        .map(|mip| mip.data.len())
        .sum::<usize>();
    working
        .resize(metadata_bytes + encoded)
        .map_err(|_| error(ParseError::new(0, ErrorKind::Allocation)))?;
    if texture.is_static_webp() {
        super::webp::decode_texture(&mut texture, limits, embedded_bytes, budget, working)
            .map_err(error)?;
        return Ok(Some(texture));
    }
    if !texture.is_video()
        && !texture
            .prepare_embedded_image(
                embedded_bytes,
                limits.max_dimension,
                limits.max_pixels,
                budget,
                |rgba| {
                    // Keep decoded mipmaps and the native decoder's intermediate
                    // buffers alongside the existing encoded data.
                    working
                        .resize(metadata_bytes + encoded + 5 * rgba as usize)
                        .map_err(|_| ParseError::new(0, ErrorKind::Allocation))
                },
            )
            .map_err(error)?
    {
        return Err(error(ParseError::new(0, ErrorKind::LimitExceeded)));
    }
    Ok(Some(texture))
}

fn load_texture_candidates<'a>(
    sources: &mut SceneAssetSources,
    candidates: impl IntoIterator<Item = (usize, &'a str, bool)>,
    mut limits: TexLimits,
    staging: TextureStaging,
    budget: &mut ReadBudget<'_>,
    working: &mut crate::Reservation,
) -> Result<PreparedImageTextures, SceneResolveError> {
    let TextureStaging {
        mut embedded_bytes,
        mut wire_bytes,
        defer_video,
    } = staging;
    let mut seen = BTreeSet::new();
    let mut textures = BTreeMap::new();
    let mut native_upload_formats = BTreeMap::new();
    let mut deferred_textures = BTreeMap::new();
    let mut format_bytes = 0;
    let mut remaining_mips = 16_384usize;
    let mut explicit_counts = false;
    let mut static_textures = 0;
    let mut retained = working.bytes();
    for (object, name, required) in candidates {
        // The previous candidate's temporary buffers have been dropped.
        if working.bytes() != retained {
            working.resize(retained).expect("reduce texture charge");
        }
        budget.checkpoint(0).map_err(|cause| {
            diagnostic(
                ResolveLocation::ImageTexture { object },
                name.as_bytes(),
                cause,
            )
        })?;
        if !seen.insert(name) {
            continue;
        }
        let path = format!("materials/{name}.tex");
        let error = |cause| {
            diagnostic(
                ResolveLocation::ImageTexture { object },
                path.as_bytes(),
                cause,
            )
        };
        let raw = AssetName::new(path.as_bytes()).and_then(|asset| {
            sources.inspect(&asset, budget, |reader| {
                RawTex::parse_upload(reader, limits, Some(working))
            })
        });
        let (format, raw) = match raw {
            Err(cause) if !required && skip_optional_texture_error(&cause) => continue,
            result => result.map_err(&error)?,
        };
        let mut keep_format = || {
            let bytes = 8 + name.len() + 4 * usize::from(native_upload_formats.is_empty());
            if required && format_bytes + bytes <= 1 << 20 {
                format_bytes += bytes;
                native_upload_formats.insert(name.to_owned(), format);
            }
        };
        if let Some(MipmapRead::Loaded(raw)) = raw {
            let mut texture = match raw.validate(budget) {
                Err(cause) if !required && skip_optional_texture_error(&cause) => continue,
                result => result.map_err(&error)?,
            };
            if texture.is_static_webp() || (defer_video && texture.is_video()) {
                deferred_textures.insert(name.to_owned(), required);
                keep_format();
                continue;
            }
            let video = texture.is_video();
            let embedded = !video
                && matches!(
                    texture.embedded_format,
                    super::TexEmbeddedFormat::FreeImage(_)
                );
            let available = if embedded {
                &mut embedded_bytes
            } else {
                &mut limits.max_expanded_bytes
            };
            if embedded {
                let encoded = texture_payload(&texture);
                match texture.prepare_embedded_image(
                    *available,
                    limits.max_dimension,
                    limits.max_pixels,
                    budget,
                    |rgba| {
                        working
                            .resize(retained + encoded + 5 * rgba as usize)
                            .map_err(|_| ParseError::new(0, ErrorKind::Allocation))
                    },
                ) {
                    Ok(false) => {
                        deferred_textures.insert(name.to_owned(), required);
                        keep_format();
                        continue;
                    }
                    Err(cause) if !required && skip_optional_texture_error(&cause) => continue,
                    Err(cause) => return Err(error(cause)),
                    Ok(true) => {}
                }
            }
            let payload = texture_payload(&texture);
            let mips = texture.images.iter().map(Vec::len).sum::<usize>();
            let mip_bytes = if embedded { 20 } else { 12 };
            let needs_counts = texture.deferred_image_decode
                || (texture.animation.is_none() && texture.images.len() > 1);
            let frame_bytes =
                texture.animation.as_ref().map_or_else(
                    || 4 * usize::from(explicit_counts || needs_counts),
                    |animation| 16 + 32 * animation.frames.len(),
                ) + 4 * static_textures * usize::from(!explicit_counts && needs_counts);
            let metadata =
                32 + name.len() + 4 * texture.images.len() + mip_bytes * mips + frame_bytes;
            if name.len() > 1 << 20
                || mips > remaining_mips
                || payload.saturating_add(metadata) > wire_bytes
                || textures.len() == 16_384
                || payload as u64 > *available
            {
                deferred_textures.insert(name.to_owned(), required);
                keep_format();
                continue;
            }
            remaining_mips -= mips;
            wire_bytes -= payload + metadata;
            *available -= payload as u64;
            explicit_counts |= needs_counts;
            static_textures += usize::from(texture.animation.is_none());
            retained += payload;
            textures.insert(name.to_owned(), texture);
        } else {
            if matches!(raw, Some(MipmapRead::PayloadLimit(_))) {
                deferred_textures.insert(name.to_owned(), required);
            }
            keep_format();
        }
    }
    if working.bytes() != retained {
        working.resize(retained).expect("reduce texture charge");
    }
    // The format table must not displace a staged texture. LWMP v18 also
    // requires an image count for earlier static rows.
    if format_bytes + 4 * static_textures * usize::from(!explicit_counts) > wire_bytes {
        native_upload_formats.clear();
    }
    Ok(PreparedImageTextures {
        textures,
        native_upload_formats,
        deferred_textures,
    })
}

fn skip_optional_texture_error(error: &ParseError) -> bool {
    !matches!(error.kind, ErrorKind::Cancelled | ErrorKind::Allocation)
}

fn texture_payload(texture: &Tex) -> usize {
    texture
        .images
        .iter()
        .flatten()
        .map(|mip| mip.data.len())
        .sum()
}

struct SheetLoader<'a, 'b> {
    sources: &'a mut SceneAssetSources,
    input: InputLimits,
    textures: &'a BTreeMap<String, Tex>,
    budget: &'a mut ReadBudget<'b>,
    cache: BTreeMap<String, Option<(TextureFormat, TexSpritesheet)>>,
    sheets: Vec<ParticleSheet>,
}

impl SheetLoader<'_, '_> {
    fn load_grid(
        &mut self,
        slot: usize,
        name: &str,
    ) -> Result<Option<(TextureFormat, TexSpritesheet)>, SceneResolveError> {
        let reference = format!("materials/{name}.tex");
        let error = |cause| {
            diagnostic(
                ResolveLocation::ParticleTexture { object: slot },
                reference.as_bytes(),
                cause,
            )
        };
        let metadata = if let Some(tex) = self.textures.get(name) {
            Ok((
                tex.format,
                [tex.width, tex.height],
                tex.animation
                    .as_ref()
                    .and_then(|animation| animation.compiled_grid().copied()),
            ))
        } else {
            let asset = AssetName::new(reference.as_bytes()).map_err(&error)?;
            let payload_limit = self
                .input
                .max_asset_bytes
                .min(TexLimits::MAX_UPLOAD_BYTES as u64);
            let limits = TexLimits {
                max_input_bytes: self.input.max_asset_bytes,
                max_stored_bytes: payload_limit,
                max_expanded_bytes: payload_limit,
                ..TexLimits::default()
            };
            self.sources.inspect(&asset, self.budget, |reader| {
                super::tex::read_particle_sheet(reader, limits)
            })
        };

        match metadata {
            Ok((format, _, Some(grid))) => Ok(Some((format, grid))),
            Ok((format, size, None)) => {
                let sidecar = load_sidecar(self.sources, name, slot, self.input, self.budget)?;
                let grid = sidecar
                    .as_ref()
                    .and_then(|asset| sidecar_grid(&asset.input, size))
                    .unwrap_or_default();
                Ok(Some((format, grid)))
            }
            Err(cause) if cause.kind == ErrorKind::NotFound => {
                let sidecar = load_sidecar(self.sources, name, slot, self.input, self.budget)?;
                if sidecar.is_some_and(|asset| asset.input.spritesheet_sequence.is_some()) {
                    Err(error(cause))
                } else {
                    Ok(None)
                }
            }
            Err(cause) => Err(error(cause)),
        }
    }

    fn visit(
        &mut self,
        slot: usize,
        path: &mut Vec<u32>,
        name: Option<&str>,
        children: &[Option<Arc<ResolvedParticle>>],
    ) -> Result<(), SceneResolveError> {
        let location = ResolveLocation::ParticleTexture { object: slot };
        self.budget
            .checkpoint(0)
            .map_err(|cause| diagnostic(location, b"", cause))?;
        if let Some(name) = name {
            let grid = if let Some(grid) = self.cache.get(name) {
                *grid
            } else {
                let grid = self.load_grid(slot, name)?;
                self.cache.insert(name.to_owned(), grid);
                grid
            };
            if let Some((format, grid)) = grid {
                self.sheets.push(ParticleSheet {
                    slot,
                    children: path.clone(),
                    grid,
                    format: Some(format),
                });
            }
        }
        for (index, child) in children.iter().enumerate() {
            if let Some(child) = child {
                path.push(index as u32);
                self.visit(
                    slot,
                    path,
                    material_texture(child.material()),
                    child.children(),
                )?;
                path.pop();
            }
        }
        Ok(())
    }
}

fn load_texture(
    sources: &mut SceneAssetSources,
    name: &str,
    object: usize,
    input: InputLimits,
    tex: TexLimits,
    budget: &mut ReadBudget<'_>,
) -> Result<ResolvedTexture, SceneResolveError> {
    let path = format!("materials/{name}.tex");
    let location = ResolveLocation::ParticleTexture { object };
    let error = |cause| diagnostic(location.clone(), path.as_bytes(), cause);
    let loaded = sources
        .read_bounded(
            &AssetName::new(path.as_bytes()).map_err(error)?,
            tex.max_input_bytes.min(input.max_asset_bytes),
            budget,
        )
        .map_err(error)?;
    let mut parse_budget = budget.for_loaded_bytes(
        loaded.bytes.len() as u64 + tex.max_json_bytes.min(loaded.bytes.len() as u64),
    );
    let mut reader =
        CheckedReader::new(Cursor::new(&loaded.bytes), &mut parse_budget).map_err(error)?;
    let texture = RawTex::parse(&mut reader, tex)
        .and_then(|raw| raw.validate(budget))
        .map_err(error)?;
    drop(loaded.bytes);

    let sidecar = load_sidecar(sources, name, object, input, budget)?;
    let sidecar_grid = sidecar
        .as_ref()
        .and_then(|sidecar| sidecar_grid(&sidecar.input, [texture.width, texture.height]));
    Ok(ResolvedTexture {
        texture: AssetDocument {
            origin: loaded.origin,
            input: texture,
        },
        sidecar,
        sidecar_grid,
    })
}

fn load_sidecar(
    sources: &mut SceneAssetSources,
    name: &str,
    object: usize,
    input: InputLimits,
    budget: &mut ReadBudget<'_>,
) -> Result<Option<AssetDocument<TexMetadata>>, SceneResolveError> {
    let path = format!("materials/{name}.tex-json");
    let location = ResolveLocation::ParticleTextureSidecar { object };
    let error = |cause| diagnostic(location.clone(), path.as_bytes(), cause);
    let sidecar_name = AssetName::new(path.as_bytes()).map_err(error)?;
    match sources.read_bounded(
        &sidecar_name,
        input.max_asset_bytes.min(input.max_table_bytes),
        budget,
    ) {
        Ok(loaded) => {
            let parsed = RawTexMetadata::decode_read(&loaded.bytes, input, budget)
                .and_then(|raw| raw.validate(budget));
            match parsed {
                Ok(input) => Ok(Some(AssetDocument {
                    origin: loaded.origin,
                    input,
                })),
                // Native keeps the embedded grid if the optional JSON is malformed.
                Err(cause) if cause.kind == ErrorKind::InvalidHeader => Ok(None),
                Err(cause) => Err(error(cause)),
            }
        }
        Err(cause)
            if matches!(
                cause.kind,
                ErrorKind::NotFound | ErrorKind::NotRegularFile | ErrorKind::Io(_)
            ) =>
        {
            Ok(None)
        }
        Err(cause) => Err(error(cause)),
    }
}

fn sidecar_grid(sidecar: &TexMetadata, [width, height]: [u32; 2]) -> Option<TexSpritesheet> {
    sidecar
        .spritesheet_sequence
        .as_ref()?
        .for_texture_size(width, height)
        .ok()
        .flatten()
}

fn particle_texture(links: &ObjectAssetLinks) -> Option<&str> {
    material_texture(particle_material(links))
}

fn particle_material(links: &ObjectAssetLinks) -> Option<&Arc<AssetDocument<MaterialMetadata>>> {
    match links {
        ObjectAssetLinks::ParticleExternal { definition } => definition.material(),
        ObjectAssetLinks::ParticleInline { material, .. } => material.as_ref(),
        _ => None,
    }
}

fn material_texture(material: Option<&Arc<AssetDocument<MaterialMetadata>>>) -> Option<&str> {
    let material = material?;
    let (_, name) = material.input.passes.first()?.textures.first_key_value()?;
    file_texture(name)
}

fn add_material_textures<'a>(pass: &'a MaterialPass, add: &mut impl FnMut(&'a str)) {
    for name in pass.textures.values().chain(pass.user_textures.values()) {
        add(name);
    }
}

fn file_texture(name: &str) -> Option<&str> {
    if name.is_empty()
        || name.starts_with("_rt_")
        || name.starts_with("_alias_")
        || matches!(name, "$mediaThumbnail" | "$mediaPreviousThumbnail")
    {
        return None;
    }
    Some(name)
}

fn diagnostic(location: ResolveLocation, reference: &[u8], cause: ParseError) -> SceneResolveError {
    SceneResolveError {
        location,
        reference: reference.to_vec(),
        cause,
    }
}
