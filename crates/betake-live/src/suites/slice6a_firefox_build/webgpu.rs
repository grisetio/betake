use std::path::Path;

use serde_json::{Value, json};

use super::browser::{BrowserRequest, overrides, run_browser};
use crate::registry::{CaseError, CaseOutcome, PrefValue};

pub const WEBGPU_PAGE: &str = "webgpu.html";
pub const WEBGPU_REPORT: &str = "webgpu";

pub fn stock_windowed_adapter() -> Value {
    json!({
        "info": {
            "vendor": "",
            "architecture": "",
            "device": "",
            "description": "",
            "subgroupMinSize": 4,
            "subgroupMaxSize": 128,
            "isFallbackAdapter": false,
        },
        "preferredFormat": "bgra8unorm",
        "wgslLanguageFeatures": [
            "packed_4x8_integer_dot_product",
            "pointer_composite_access",
            "readonly_and_readwrite_storage_textures",
        ],
        "features": [
            "bgra8unorm-storage",
            "clip-distances",
            "core-features-and-limits",
            "depth-clip-control",
            "depth32float-stencil8",
            "dual-source-blending",
            "float32-blendable",
            "float32-filterable",
            "indirect-first-instance",
            "rg11b10ufloat-renderable",
            "shader-f16",
            "texture-compression-astc",
            "texture-compression-astc-sliced-3d",
            "texture-compression-bc",
            "texture-compression-bc-sliced-3d",
            "texture-compression-etc2",
            "timestamp-query",
        ],
        "limits": {
            "maxBindGroups": 8,
            "maxBindGroupsPlusVertexBuffers": 24,
            "maxBindingsPerBindGroup": 4_294_967_295_u64,
            "maxBufferSize": 2_147_483_644,
            "maxColorAttachmentBytesPerSample": 64,
            "maxColorAttachments": 8,
            "maxComputeInvocationsPerWorkgroup": 1024,
            "maxComputeWorkgroupSizeX": 1024,
            "maxComputeWorkgroupSizeY": 1024,
            "maxComputeWorkgroupSizeZ": 1024,
            "maxComputeWorkgroupStorageSize": 32768,
            "maxComputeWorkgroupsPerDimension": 65535,
            "maxDynamicStorageBuffersPerPipelineLayout": 9,
            "maxDynamicUniformBuffersPerPipelineLayout": 12,
            "maxInterStageShaderVariables": 31,
            "maxSampledTexturesPerShaderStage": 64,
            "maxSamplersPerShaderStage": 16,
            "maxStorageBufferBindingSize": 2_147_483_644,
            "maxStorageBuffersInFragmentStage": 9,
            "maxStorageBuffersInVertexStage": 9,
            "maxStorageBuffersPerShaderStage": 9,
            "maxStorageTexturesInFragmentStage": 32,
            "maxStorageTexturesInVertexStage": 32,
            "maxStorageTexturesPerShaderStage": 32,
            "maxTextureArrayLayers": 2048,
            "maxTextureDimension1D": 16384,
            "maxTextureDimension2D": 16384,
            "maxTextureDimension3D": 2048,
            "maxUniformBufferBindingSize": 2_147_483_644,
            "maxUniformBuffersPerShaderStage": 12,
            "maxVertexAttributes": 31,
            "maxVertexBufferArrayStride": 2048,
            "maxVertexBuffers": 8,
            "minStorageBufferOffsetAlignment": 32,
            "minUniformBufferOffsetAlignment": 256,
        },
    })
}

pub fn webgpu_report(app: &Path, prefs: &[(String, PrefValue)]) -> CaseOutcome<Value> {
    let overridden = overrides(prefs);
    let result = run_browser(
        app,
        &BrowserRequest {
            prefs: &overridden,
            ..BrowserRequest::new(WEBGPU_PAGE, WEBGPU_REPORT)
        },
    )?;
    result
        .reports
        .get(WEBGPU_REPORT)
        .cloned()
        .ok_or_else(|| CaseError::error("KeyError", WEBGPU_REPORT))
}
