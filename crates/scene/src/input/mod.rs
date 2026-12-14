//! Bounded, GL-free input parsing. This is not yet wired to native scene loading.
mod reader;
pub use reader::{CheckedReader, ErrorKind, ParseError, ReadBudget, checked_range};
mod package;
pub use package::{AssetName, InputLimits, PackageAssets, PackageEntry, PackageIndex};
mod assets;
pub use assets::DirectoryAssets;
mod source;
pub(crate) use source::ScenePackages;
pub use source::{AssetOrigin, AssetSource, LoadedAsset, SceneAssetSources};
mod project;
pub use project::{ProjectKind, ProjectMetadata, RawProject};
mod property;
pub use property::{
    ComboOption, ComboValue, PropertyDefinition, PropertyKind, RawProperty, parse_slider_override,
};
mod tex;
mod webp;
pub use tex::{
    RawTex, Tex, TexAnimation, TexAnimationVersion, TexContainer, TexEmbeddedFormat, TexFrame,
    TexLimits, TexMipmap, TexSpriteSample, TexSpritesheet, TextureFormat,
};
mod tex_metadata;
mod texture_resolve;
pub use tex_metadata::{RawTexMetadata, TexMetadata, TexSpritesheetSequence};
pub(crate) use texture_resolve::load_deferred_texture;
pub use texture_resolve::{
    ParticleSheet, PreparedImageTextures, ResolvedTexture, TextureResolveLimits, TextureStaging,
};
mod mdl;
pub use mdl::{
    Mdl, MdlAuxiliaryElement, MdlAuxiliaryTrack, MdlBone, MdlBoneDirection, MdlClip, MdlClipMarker,
    MdlFrame, MdlIkGroup, MdlIkRule, MdlIkSubgroup, MdlLimits, MdlVersion, MdlVertex, RawMdl,
};
mod model;
pub use model::{ModelMetadata, RawModel};
mod material;
mod pass;
pub use material::{
    BlendingMode, CullingMode, DepthTestMode, DepthWriteMode, MaterialMetadata, MaterialPass,
    RawMaterial,
};
mod effect;
pub use effect::{
    EffectCommand, EffectFbo, EffectMetadata, EffectPass, EffectPassRoute, RawEffect,
};

mod scene_settings;
pub use scene_settings::{
    CameraSettings, GeneralSettings, RawSceneSettings, SceneProjection, SceneSettings,
    SettingReference, SettingValue, UserSetting,
};
mod timeline;
pub use timeline::{Timeline, TimelineEvent, TimelineHandle, TimelineKey, TimelineOptions};
mod camera_path;
pub use camera_path::{CameraPath, CameraPathMode};

mod object;

pub use object::{ObjectInput, ObjectKind, ObjectMetadata, RawObject, SoundPayload};

mod text;
pub use text::TextPayload;

mod image;
pub use image::{
    ImageAnimationLayer, ImageEffectPassOverride, ImageEffectReference, ImagePayload,
    InstanceTexturePatch,
};

mod particle;
mod particle_behavior;
mod particle_definition;
pub use particle::{
    ParticleInstanceOverride, ParticlePayload, ParticleSource, RawParticleDefinition,
};
pub use particle_behavior::{
    ParticleInitializer, ParticleOperator, ParticleTurbulence, ParticleTurbulentVelocityRandom,
    ParticleVortex,
};
pub use particle_definition::{
    ParticleChild, ParticleControlPoint, ParticleDefinition, ParticleEmitter, ParticleRenderer,
};

mod scene;
pub use scene::{RawScene, SceneInput};
mod object_order;
pub use object_order::{ObjectOrderError, SceneObjectOrder};
mod resolve;
pub use resolve::{
    AssetDocument, ObjectAssetLinks, ResolveLimits, ResolveLocation, ResolvedEffect, ResolvedModel,
    ResolvedParticle, SceneAssetGraph, SceneResolveError, load_scene_assets,
};
