//! Resolve scene metadata and puppet meshes without evaluating animation or preparing rendering.
use super::{
    AssetName, AssetOrigin, AssetSource, CameraPath, EffectMetadata, ErrorKind, InputLimits,
    LoadedAsset, MaterialMetadata, Mdl, MdlLimits, ModelMetadata, ParseError, RawEffect,
    RawMaterial, RawMdl, RawModel, RawScene, ReadBudget, SceneAssetSources, SceneInput,
    SettingValue,
};
use super::{ParticleDefinition, ParticleSource, RawParticleDefinition};
use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::AtomicBool},
};

const BLOOM_MODEL: &str = "models/wpenginelinux.json";
const BLOOM_MATERIAL: &str = "materials/wpenginelinux.json";
const BLOOM_EFFECT: &str = "effects/wpenginelinux/bloomeffect.json";
const COMPOSITE_TINT_MATERIAL: &str = "materials/effects/tint.json";
const COLOR_BLEND_MATERIAL: &str = "materials/util/effectpassthrough.json";

fn builtin_document(name: &[u8]) -> Option<&'static [u8]> {
    Some(match std::str::from_utf8(name).ok()? {
        BLOOM_MODEL => {
            include_bytes!("../../../../src/WallpaperEngine/Assets/resources/bloom_model.json")
        }
        BLOOM_MATERIAL => {
            include_bytes!("../../../../src/WallpaperEngine/Assets/resources/bloom_material.json")
        }
        BLOOM_EFFECT => {
            include_bytes!("../../../../src/WallpaperEngine/Assets/resources/bloom_effect.json")
        }
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct ResolveLimits {
    pub input: InputLimits,
    /// Per-document puppet input, decode work and output bounds.
    pub mdl: MdlLimits,
    /// Cumulative conservative JSON payload estimates across unique typed documents.
    /// Each charge is the source length plus 128 bytes per lexical token,
    /// the same estimate used for the per-document bound.
    pub max_json_bytes: u64,
    /// Cumulative decoded allocation requests across unique puppet documents.
    pub max_mdl_output_bytes: u64,
    /// Unique typed documents, including the scene root; this is not a heap budget.
    pub max_documents: usize,
    /// Edges encountered in parsed documents, including repeated edges to cached targets.
    /// A cached document's outgoing edges are counted only when it is first loaded.
    pub max_references: usize,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveLocation {
    ParticleChild {
        object: usize,
        definition: Option<AssetName>,
        child: usize,
    },
    Scene,
    CameraPath {
        object: usize,
    },
    GeneratedBloom,
    GeneratedImageMaterial {
        object: usize,
    },
    ImageTexture {
        object: usize,
    },
    ParticleTexture {
        object: usize,
    },
    ParticleTextureSidecar {
        object: usize,
    },
    ParticleDefinition {
        object: usize,
    },
    ParticleMaterial {
        object: usize,
        definition: Option<AssetName>,
    },
    ImageModel {
        object: usize,
    },
    ModelMaterial {
        model: AssetName,
    },
    ModelPuppet {
        model: AssetName,
    },
    ImageEffect {
        object: usize,
        effect: usize,
    },
    EffectMaterial {
        effect: AssetName,
        pass: usize,
    },
}
#[derive(Debug)]
pub struct SceneResolveError {
    pub location: ResolveLocation,
    pub reference: Vec<u8>,
    pub cause: ParseError,
}
impl std::fmt::Display for SceneResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "scene asset {:?} ({:?}): {}",
            String::from_utf8_lossy(&self.reference),
            self.location,
            self.cause
        )
    }
}
impl std::error::Error for SceneResolveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}
#[derive(Debug)]
pub struct AssetDocument<T> {
    pub origin: AssetOrigin,
    pub input: T,
}
type CameraPathDocument = Arc<AssetDocument<Vec<CameraPath>>>;
#[derive(Debug)]
pub struct ResolvedModel {
    document: AssetDocument<ModelMetadata>,
    material: Arc<AssetDocument<MaterialMetadata>>,
    puppet: Option<Arc<AssetDocument<Mdl>>>,
}
impl ResolvedModel {
    pub fn document(&self) -> &AssetDocument<ModelMetadata> {
        &self.document
    }
    pub fn material(&self) -> &Arc<AssetDocument<MaterialMetadata>> {
        &self.material
    }
    pub fn puppet(&self) -> Option<&Arc<AssetDocument<Mdl>>> {
        self.puppet.as_ref()
    }
}
#[derive(Debug)]
pub struct ResolvedEffect {
    document: AssetDocument<EffectMetadata>,
    pass_materials: Vec<Option<Arc<AssetDocument<MaterialMetadata>>>>,
}
impl ResolvedEffect {
    pub fn document(&self) -> &AssetDocument<EffectMetadata> {
        &self.document
    }
    pub fn pass_materials(&self) -> &[Option<Arc<AssetDocument<MaterialMetadata>>>] {
        &self.pass_materials
    }
}
#[derive(Debug)]
pub struct ResolvedParticle {
    document: AssetDocument<ParticleDefinition>,
    material: Option<Arc<AssetDocument<MaterialMetadata>>>,
    children: Vec<Option<Arc<ResolvedParticle>>>,
    depth: usize,
    descendants: usize,
}
impl ResolvedParticle {
    pub fn document(&self) -> &AssetDocument<ParticleDefinition> {
        &self.document
    }
    pub fn material(&self) -> Option<&Arc<AssetDocument<MaterialMetadata>>> {
        self.material.as_ref()
    }
    /// Slots preserve the authored descriptor order.
    pub fn children(&self) -> &[Option<Arc<ResolvedParticle>>] {
        &self.children
    }
}
#[derive(Debug)]
pub enum ObjectAssetLinks {
    Image {
        model: Arc<ResolvedModel>,
        effects: Vec<Arc<ResolvedEffect>>,
    },
    ParticleInline {
        material: Option<Arc<AssetDocument<MaterialMetadata>>>,
        children: Vec<Option<Arc<ResolvedParticle>>>,
    },
    ParticleExternal {
        definition: Arc<ResolvedParticle>,
    },
    CameraPath(CameraPathDocument),
    None,
}

impl ObjectAssetLinks {
    pub fn camera_paths(&self) -> Option<&Arc<AssetDocument<Vec<CameraPath>>>> {
        match self {
            Self::CameraPath(document) => Some(document),
            _ => None,
        }
    }

    pub fn particle_children(&self) -> &[Option<Arc<ResolvedParticle>>] {
        match self {
            Self::ParticleInline { children, .. } => children,
            Self::ParticleExternal { definition } => definition.children(),
            _ => &[],
        }
    }
}

/// Resolved scene documents and puppet inputs. Object order and Particle textures
/// can be resolved from these documents. Sharing is local to each load.
#[derive(Debug)]
pub struct SceneAssetGraph {
    origin: AssetOrigin,
    input: SceneInput,
    objects: Vec<ObjectAssetLinks>,
    generated_bloom: Option<(Arc<ResolvedModel>, Arc<ResolvedEffect>)>,
    generated_image_materials: Vec<Arc<AssetDocument<MaterialMetadata>>>,
}
impl SceneAssetGraph {
    pub fn origin(&self) -> &AssetOrigin {
        &self.origin
    }
    pub fn input(&self) -> &SceneInput {
        &self.input
    }
    pub fn objects(&self) -> &[ObjectAssetLinks] {
        &self.objects
    }
    pub(crate) fn generated_bloom(&self) -> Option<(&ResolvedModel, &ResolvedEffect)> {
        self.generated_bloom
            .as_ref()
            .map(|(model, effect)| (model.as_ref(), effect.as_ref()))
    }
    /// Generated layout is relative to the resolved scene projection. Native
    /// planning applies that extent after automatic projection has been resolved.
    pub(crate) fn generated_bloom_image(&self) -> (super::ObjectMetadata, super::ImagePayload) {
        use super::{
            ImageEffectPassOverride, ImageEffectReference, ImagePayload, ObjectMetadata,
            UserSetting,
        };
        use glam::{Vec2, Vec3, Vec4};

        let setting = UserSetting::default_value;
        let common = ObjectMetadata {
            id: -1,
            name: "bloomimagewpenginelinux".into(),
            dependencies: Vec::new(),
            parent: None,
            origin: setting(SettingValue::Vec3(Vec3::new(0.5, 0.5, 0.0))),
            scale: setting(SettingValue::Vec3(Vec3::ONE)),
            angles: setting(SettingValue::Vec3(Vec3::ZERO)),
            visible: setting(SettingValue::Bool(true)),
            group_parallax_depth: None,
        };
        let image = ImagePayload {
            model_reference: BLOOM_MODEL.into(),
            direct_mesh: false,
            scale: setting(SettingValue::Vec3(Vec3::ONE)),
            angles: setting(SettingValue::Vec3(Vec3::ZERO)),
            visible: setting(SettingValue::Bool(true)),
            alpha: setting(SettingValue::Float(1.0)),
            color: setting(SettingValue::Vec4(Vec4::ONE)),
            alignment: "center".into(),
            size: setting(SettingValue::Vec2(Vec2::ONE)),
            parallax_depth: setting(SettingValue::Vec2(Vec2::ZERO)),
            color_blend_mode: setting(SettingValue::Int(0)),
            brightness: setting(SettingValue::Float(1.0)),
            effects: vec![ImageEffectReference {
                id: 15_242_000,
                name: String::new(),
                visible: setting(SettingValue::Bool(true)),
                file_reference: BLOOM_EFFECT.into(),
                passes: (0..3)
                    .map(|_| ImageEffectPassOverride {
                        id: -1,
                        combos: BTreeMap::new(),
                        constants: ["bloomstrength", "bloomthreshold"]
                            .map(|name| (name.into(), setting(SettingValue::Float(0.0))))
                            .into(),
                        textures: BTreeMap::new(),
                        user_textures: BTreeMap::new(),
                    })
                    .collect(),
            }],
            animation_layers: Vec::new(),
            instance_texture_patch: None,
        };
        (common, image)
    }
    pub(crate) fn generated_materials(
        &self,
    ) -> impl Iterator<Item = &AssetDocument<MaterialMetadata>> {
        let bloom = self
            .generated_bloom()
            .into_iter()
            .flat_map(|(model, effect)| {
                std::iter::once(model.material()).chain(effect.pass_materials().iter().flatten())
            });
        self.generated_image_materials
            .iter()
            .chain(bloom)
            .map(Arc::as_ref)
    }
    pub fn object_order(
        &self,
        cancel: &AtomicBool,
    ) -> Result<super::SceneObjectOrder, super::ObjectOrderError> {
        super::SceneObjectOrder::compile(&self.input, cancel)
    }
}
/// Load and validate the scene and its model, effect, particle and camera path dependencies.
/// References are relative to the asset roots, not the referring document's directory.
/// Missing particle definitions or materials fail verification; native rendering may
/// instead continue with defaults. Instance overrides remain in `SceneInput` and are
/// not applied to shared materials. This load does not provide a filesystem snapshot.
pub fn load_scene_assets(
    sources: &mut SceneAssetSources,
    name: AssetName,
    limits: ResolveLimits,
    budget: &mut ReadBudget<'_>,
) -> Result<SceneAssetGraph, SceneResolveError> {
    let mut loader = Loader {
        sources,
        budget,
        limits,
        json_bytes: limits.max_json_bytes,
        mdl_output_bytes: limits.max_mdl_output_bytes,
        documents: 0,
        references: 0,
        models: BTreeMap::new(),
        materials: BTreeMap::new(),
        puppets: BTreeMap::new(),
        effects: BTreeMap::new(),
        particles: BTreeMap::new(),
        camera_paths: BTreeMap::new(),
    };
    let root = loader.document(name, ResolveLocation::Scene, |bytes, l, b| {
        let (raw, payload) = RawScene::decode_read(bytes, l, b)?;
        Ok((raw.validate(b)?, payload))
    })?;
    let mut objects = Vec::new();
    let mut generated_image_paths = BTreeMap::new();
    for (index, object) in root.input.objects.iter().enumerate() {
        loader.checkpoint(&root.origin.name, ResolveLocation::Scene)?;
        objects.push(if let Some(image) = object.image() {
            if image
                .effects
                .iter()
                .flat_map(|effect| &effect.passes)
                .any(|pass| {
                    pass.combos.get("COMPOSITE") == Some(&2)
                        && pass.constants.contains_key("compositecolor")
                })
            {
                generated_image_paths
                    .entry(COMPOSITE_TINT_MATERIAL)
                    .or_insert(index);
            }
            let blend = &image.color_blend_mode;
            let positive_blend = match blend.value {
                SettingValue::Bool(value) => value,
                SettingValue::Int(value) => value > 0,
                SettingValue::Float(value) => value >= 1.0,
                SettingValue::Vec2(value) => value.x >= 1.0,
                SettingValue::Vec3(value) => value.x >= 1.0,
                SettingValue::Vec4(value) => value.x >= 1.0,
                _ => false,
            };
            if positive_blend || blend.reference.is_some() || blend.script.is_some() {
                generated_image_paths
                    .entry(COLOR_BLEND_MATERIAL)
                    .or_insert(index);
            }
            ObjectAssetLinks::Image {
                model: loader.model(
                    &image.model_reference,
                    image.direct_mesh,
                    ResolveLocation::ImageModel { object: index },
                )?,
                effects: image
                    .effects
                    .iter()
                    .enumerate()
                    .map(|(effect, input)| {
                        loader.effect(
                            &input.file_reference,
                            ResolveLocation::ImageEffect {
                                object: index,
                                effect,
                            },
                        )
                    })
                    .collect::<Result<_, _>>()?,
            }
        } else if let Some(particle) = object.particle() {
            match &particle.source {
                ParticleSource::Inline(definition) => ObjectAssetLinks::ParticleInline {
                    material: definition
                        .material_reference
                        .as_ref()
                        .map(|path| {
                            loader.material(
                                path,
                                ResolveLocation::ParticleMaterial {
                                    object: index,
                                    definition: None,
                                },
                            )
                        })
                        .transpose()?,
                    children: loader
                        .particle_children(definition, index, None, &mut Vec::new(), 1)?
                        .children,
                },
                ParticleSource::Reference(path) => ObjectAssetLinks::ParticleExternal {
                    definition: loader.particle(
                        path,
                        index,
                        ResolveLocation::ParticleDefinition { object: index },
                        &mut Vec::new(),
                        0,
                    )?,
                },
            }
        } else if let Some(path) = object.camera_path() {
            loader
                .camera_paths(path, ResolveLocation::CameraPath { object: index })?
                .map_or(ObjectAssetLinks::None, ObjectAssetLinks::CameraPath)
        } else {
            ObjectAssetLinks::None
        });
    }
    loader.checkpoint(&root.origin.name, ResolveLocation::Scene)?;
    let bloom = &root.input.settings.general.bloom;
    let enabled = match bloom.value {
        SettingValue::Bool(value) => value,
        SettingValue::Int(value) => value != 0,
        SettingValue::Float(value) => value.trunc() != 0.0,
        SettingValue::Vec2(value) => value.x != 0.0,
        SettingValue::Vec3(value) => value.x != 0.0,
        SettingValue::Vec4(value) => value.x != 0.0,
        _ => false,
    };
    let generated_bloom = if enabled || bloom.reference.is_some() {
        match loader.bloom() {
            // The selected property value is applied when building the native
            // plan. A missing or invalid optional dependency must not fail a
            // plan that leaves Bloom disabled.
            Err(error) if bloom.reference.is_some() && error.cause.kind != ErrorKind::Cancelled => {
                None
            }
            result => Some(result?),
        }
    } else {
        None
    };
    let mut generated_image_materials = Vec::new();
    for (path, object) in generated_image_paths {
        match loader.material(path, ResolveLocation::GeneratedImageMaterial { object }) {
            Ok(material) => generated_image_materials.push(material),
            // Planning selects these passes after applying the property snapshot.
            // A failed candidate is diagnosed by native planning if selected.
            Err(error) if error.cause.kind != ErrorKind::Cancelled => {}
            Err(error) => return Err(error),
        }
    }
    Ok(SceneAssetGraph {
        origin: root.origin,
        input: root.input,
        objects,
        generated_bloom,
        generated_image_materials,
    })
}
struct Loader<'a, 'cancel> {
    sources: &'a mut SceneAssetSources,
    budget: &'a mut ReadBudget<'cancel>,
    limits: ResolveLimits,
    json_bytes: u64,
    mdl_output_bytes: u64,
    documents: usize,
    references: usize,
    models: BTreeMap<(Vec<u8>, bool), Arc<ResolvedModel>>,
    effects: BTreeMap<Vec<u8>, Arc<ResolvedEffect>>,
    particles: BTreeMap<Vec<u8>, Arc<ResolvedParticle>>,
    camera_paths: BTreeMap<Vec<u8>, Option<CameraPathDocument>>,
    materials: BTreeMap<Vec<u8>, Arc<AssetDocument<MaterialMetadata>>>,
    puppets: BTreeMap<Vec<u8>, Arc<AssetDocument<Mdl>>>,
}
// Bounds match the supported native static Particle tree.
const MAX_PARTICLE_DEPTH: usize = 16;
const MAX_PARTICLE_DESCENDANTS: usize = 256;

struct ParticleChildren {
    children: Vec<Option<Arc<ResolvedParticle>>>,
    depth: usize,
    descendants: usize,
}

impl Loader<'_, '_> {
    fn error(
        location: ResolveLocation,
        reference: Vec<u8>,
        cause: ParseError,
    ) -> SceneResolveError {
        SceneResolveError {
            location,
            reference,
            cause,
        }
    }
    fn checkpoint(
        &self,
        name: &AssetName,
        location: ResolveLocation,
    ) -> Result<(), SceneResolveError> {
        self.budget
            .checkpoint(0)
            .map_err(|e| Self::error(location, name.as_bytes().to_vec(), e))
    }
    fn request(
        &mut self,
        reference: &str,
        location: ResolveLocation,
    ) -> Result<AssetName, SceneResolveError> {
        self.budget
            .checkpoint(0)
            .map_err(|e| Self::error(location.clone(), reference.as_bytes().to_vec(), e))?;
        if self.references >= self.limits.max_references {
            return Err(Self::error(
                location,
                reference.as_bytes().to_vec(),
                ParseError::new(0, ErrorKind::LimitExceeded),
            ));
        }
        self.references += 1;
        AssetName::new(reference.as_bytes().to_vec())
            .map_err(|e| Self::error(location, reference.as_bytes().to_vec(), e))
    }
    fn document<T>(
        &mut self,
        name: AssetName,
        location: ResolveLocation,
        decode: impl FnOnce(&[u8], InputLimits, &ReadBudget<'_>) -> Result<(T, u64), ParseError>,
    ) -> Result<AssetDocument<T>, SceneResolveError> {
        let max_bytes = self
            .limits
            .input
            .max_asset_bytes
            .min(self.limits.input.max_table_bytes);
        let loaded = self.read_document(&name, &location, max_bytes)?;
        // The JSON scanner checks both budgets before allocating the decoded tree.
        let limits = InputLimits {
            max_index_bytes: self.limits.input.max_index_bytes.min(self.json_bytes),
            ..self.limits.input
        };
        let (input, payload) = decode(&loaded.bytes, limits, self.budget)
            .map_err(|e| Self::error(location, name.as_bytes().to_vec(), e))?;
        self.json_bytes -= payload;
        Ok(AssetDocument {
            origin: loaded.origin,
            input,
        })
    }
    fn read_document(
        &mut self,
        name: &AssetName,
        location: &ResolveLocation,
        max_bytes: u64,
    ) -> Result<LoadedAsset, SceneResolveError> {
        self.checkpoint(name, location.clone())?;
        if self.documents >= self.limits.max_documents
            || name.as_bytes().len() as u64 > u64::from(self.limits.input.max_string_bytes)
        {
            return Err(Self::error(
                location.clone(),
                name.as_bytes().to_vec(),
                ParseError::new(0, ErrorKind::LimitExceeded),
            ));
        }
        self.documents += 1;
        if let Some(bytes) = builtin_document(name.as_bytes()) {
            let error = |cause| Self::error(location.clone(), name.as_bytes().to_vec(), cause);
            if bytes.len() as u64 > max_bytes {
                return Err(error(ParseError::new(0, ErrorKind::LimitExceeded)));
            }
            self.budget.charge(bytes.len() as u64, 0).map_err(error)?;
            return Ok(LoadedAsset {
                bytes: bytes.to_vec(),
                origin: AssetOrigin {
                    source: AssetSource::Builtin,
                    name: name.clone(),
                },
            });
        }
        self.sources
            .read_bounded(name, max_bytes, self.budget)
            .map_err(|e| Self::error(location.clone(), name.as_bytes().to_vec(), e))
    }
    fn bloom(&mut self) -> Result<(Arc<ResolvedModel>, Arc<ResolvedEffect>), SceneResolveError> {
        let model = self.model(BLOOM_MODEL, false, ResolveLocation::GeneratedBloom)?;
        let effect = self.effect(BLOOM_EFFECT, ResolveLocation::GeneratedBloom)?;
        Ok((model, effect))
    }
    fn camera_paths(
        &mut self,
        reference: &str,
        location: ResolveLocation,
    ) -> Result<Option<CameraPathDocument>, SceneResolveError> {
        let name = self.request(reference, location.clone())?;
        if let Some(document) = self.camera_paths.get(name.as_bytes()) {
            return Ok(document.clone());
        }
        let document = match self.document(
            name.clone(),
            location,
            super::camera_path::decode_camera_paths,
        ) {
            Ok(document) => Some(Arc::new(document)),
            Err(error)
                if matches!(
                    error.cause.kind,
                    ErrorKind::NotFound | ErrorKind::InvalidHeader
                ) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        self.camera_paths
            .insert(name.as_bytes().to_vec(), document.clone());
        Ok(document)
    }
    fn model(
        &mut self,
        reference: &str,
        direct_mesh: bool,
        location: ResolveLocation,
    ) -> Result<Arc<ResolvedModel>, SceneResolveError> {
        let name = self.request(reference, location.clone())?;
        let key = (name.as_bytes().to_vec(), direct_mesh);
        if let Some(model) = self.models.get(&key) {
            return Ok(Arc::clone(model));
        }
        if direct_mesh {
            let puppet = self.puppet(reference, &name)?;
            let material_reference = puppet
                .input
                .material_reference(self.budget)
                .map_err(|error| Self::error(location, name.as_bytes().to_vec(), error))?;
            let document = AssetDocument {
                origin: puppet.origin.clone(),
                input: ModelMetadata {
                    material: material_reference.to_owned(),
                    direct_mesh: true,
                    solidlayer: false,
                    fullscreen: false,
                    passthrough: false,
                    autosize: false,
                    nopadding: false,
                    width: None,
                    height: None,
                    puppet: Some(reference.to_owned()),
                    cropoffset: glam::Vec2::ZERO,
                },
            };
            let material = self.material(
                &document.input.material,
                ResolveLocation::ModelMaterial {
                    model: name.clone(),
                },
            )?;
            let model = Arc::new(ResolvedModel {
                document,
                material,
                puppet: Some(puppet),
            });
            self.models.insert(key, Arc::clone(&model));
            return Ok(model);
        }
        let document = self.document(name.clone(), location, |bytes, l, b| {
            let (raw, payload) = RawModel::decode_read(bytes, l, b)?;
            Ok((raw.validate()?, payload))
        })?;
        let material = self.material(
            &document.input.material,
            ResolveLocation::ModelMaterial {
                model: name.clone(),
            },
        )?;
        let puppet = document
            .input
            .puppet
            .as_ref()
            .map(|path| self.puppet(path, &name))
            .transpose()?;
        let model = Arc::new(ResolvedModel {
            document,
            material,
            puppet,
        });
        self.models.insert(key, Arc::clone(&model));
        Ok(model)
    }
    fn puppet(
        &mut self,
        reference: &str,
        model: &AssetName,
    ) -> Result<Arc<AssetDocument<Mdl>>, SceneResolveError> {
        let location = ResolveLocation::ModelPuppet {
            model: model.clone(),
        };
        let name = self.request(reference, location.clone())?;
        if let Some(puppet) = self.puppets.get(name.as_bytes()) {
            return Ok(Arc::clone(puppet));
        }
        let limits = MdlLimits {
            max_output_bytes: self.limits.mdl.max_output_bytes.min(self.mdl_output_bytes),
            ..self.limits.mdl
        };
        let max_bytes = limits
            .max_input_bytes
            .min(self.limits.input.max_asset_bytes);
        let loaded = self.read_document(&name, &location, max_bytes)?;
        let input = RawMdl::from_read(loaded.bytes, limits, self.budget)
            .and_then(|raw| raw.validate(self.budget))
            .map_err(|e| Self::error(location, name.as_bytes().to_vec(), e))?;
        self.mdl_output_bytes -= input.decode_output_bytes();
        let puppet = Arc::new(AssetDocument {
            origin: loaded.origin,
            input,
        });
        self.puppets
            .insert(name.as_bytes().to_vec(), Arc::clone(&puppet));
        Ok(puppet)
    }
    fn particle(
        &mut self,
        reference: &str,
        object: usize,
        location: ResolveLocation,
        ancestors: &mut Vec<AssetName>,
        ancestors_count: usize,
    ) -> Result<Arc<ResolvedParticle>, SceneResolveError> {
        let name = self.request(reference, location.clone())?;
        if ancestors_count >= MAX_PARTICLE_DEPTH {
            return Err(Self::error(
                location,
                name.as_bytes().to_vec(),
                ParseError::new(0, ErrorKind::LimitExceeded),
            ));
        }
        if ancestors.contains(&name) {
            return Err(Self::error(
                location,
                name.as_bytes().to_vec(),
                ParseError::new(0, ErrorKind::InvalidHeader),
            ));
        }
        if let Some(particle) = self.particles.get(name.as_bytes()) {
            if ancestors_count + particle.depth > MAX_PARTICLE_DEPTH {
                return Err(Self::error(
                    location,
                    name.as_bytes().to_vec(),
                    ParseError::new(0, ErrorKind::LimitExceeded),
                ));
            }
            return Ok(Arc::clone(particle));
        }
        let document = self.document(name.clone(), location, |bytes, l, b| {
            let (raw, payload) = RawParticleDefinition::decode_read(bytes, l, b)?;
            Ok((raw.validate(b)?, payload))
        })?;
        let material = document
            .input
            .material_reference
            .as_ref()
            .map(|path| {
                self.material(
                    path,
                    ResolveLocation::ParticleMaterial {
                        object,
                        definition: Some(name.clone()),
                    },
                )
            })
            .transpose()?;
        ancestors.push(name.clone());
        let children = self.particle_children(
            &document.input,
            object,
            Some(&name),
            ancestors,
            ancestors_count + 1,
        );
        ancestors.pop();
        let ParticleChildren {
            children,
            depth,
            descendants,
        } = children?;
        let particle = Arc::new(ResolvedParticle {
            document,
            material,
            children,
            depth,
            descendants,
        });
        self.particles
            .insert(name.as_bytes().to_vec(), Arc::clone(&particle));
        Ok(particle)
    }

    fn particle_children(
        &mut self,
        definition: &ParticleDefinition,
        object: usize,
        name: Option<&AssetName>,
        ancestors: &mut Vec<AssetName>,
        ancestors_count: usize,
    ) -> Result<ParticleChildren, SceneResolveError> {
        let mut depth = 1;
        let mut descendants = 0;
        let mut children = Vec::new();
        for (child, descriptor) in definition.children.iter().enumerate() {
            let location = ResolveLocation::ParticleChild {
                object,
                definition: name.cloned(),
                child,
            };
            let reference = descriptor.particle_reference.as_deref().unwrap_or_default();
            self.budget.checkpoint(0).map_err(|cause| {
                Self::error(location.clone(), reference.as_bytes().to_vec(), cause)
            })?;
            if !matches!(
                descriptor.kind.as_str(),
                "static" | "eventspawn" | "eventfollow" | "eventdeath"
            ) || reference.is_empty()
            {
                children.push(None);
                continue;
            }
            let particle = match self.particle(
                reference,
                object,
                location.clone(),
                ancestors,
                ancestors_count,
            ) {
                Ok(particle) => Some(particle),
                Err(error)
                    if error.location == location && error.cause.kind == ErrorKind::NotFound =>
                {
                    None
                }
                Err(error) => return Err(error),
            };
            descendants += 1 + particle.as_ref().map_or(0, |particle| particle.descendants);
            if descendants > MAX_PARTICLE_DESCENDANTS {
                return Err(Self::error(
                    location,
                    reference.as_bytes().to_vec(),
                    ParseError::new(0, ErrorKind::LimitExceeded),
                ));
            }
            depth = depth.max(particle.as_ref().map_or(2, |particle| particle.depth + 1));
            children.push(particle);
        }
        Ok(ParticleChildren {
            children,
            depth,
            descendants,
        })
    }
    fn effect(
        &mut self,
        reference: &str,
        location: ResolveLocation,
    ) -> Result<Arc<ResolvedEffect>, SceneResolveError> {
        let name = self.request(reference, location.clone())?;
        if let Some(effect) = self.effects.get(name.as_bytes()) {
            return Ok(Arc::clone(effect));
        }
        let document = self.document(name.clone(), location, |bytes, l, b| {
            let (raw, payload) = RawEffect::decode_read(bytes, l, b)?;
            Ok((raw.validate(b)?, payload))
        })?;
        let mut pass_materials = Vec::new();
        for (pass, input) in document.input.passes.iter().enumerate() {
            let context = ResolveLocation::EffectMaterial {
                effect: name.clone(),
                pass,
            };
            self.checkpoint(&name, context.clone())?;
            pass_materials.push(
                input
                    .material_reference
                    .as_ref()
                    .map(|path| self.material(path, context))
                    .transpose()?,
            );
        }
        let effect = Arc::new(ResolvedEffect {
            document,
            pass_materials,
        });
        self.effects
            .insert(name.as_bytes().to_vec(), Arc::clone(&effect));
        Ok(effect)
    }
    fn material(
        &mut self,
        reference: &str,
        location: ResolveLocation,
    ) -> Result<Arc<AssetDocument<MaterialMetadata>>, SceneResolveError> {
        let name = self.request(reference, location.clone())?;
        if let Some(material) = self.materials.get(name.as_bytes()) {
            return Ok(Arc::clone(material));
        }
        let material = Arc::new(self.document(name.clone(), location, |bytes, l, b| {
            let (raw, payload) = RawMaterial::decode_read(bytes, l, b)?;
            Ok((raw.validate(b)?, payload))
        })?);
        self.materials
            .insert(name.as_bytes().to_vec(), Arc::clone(&material));
        Ok(material)
    }
}
