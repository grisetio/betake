from __future__ import annotations

from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

from tests.firefox_build_support import run_browser

WEBGPU_PAGE: Final = "webgpu.html"
WEBGPU_REPORT: Final = "webgpu"
STOCK_WINDOWED_ADAPTER: Final[Mapping[str, Any]] = {
    "info": {
        "vendor": "",
        "architecture": "",
        "device": "",
        "description": "",
        "subgroupMinSize": 4,
        "subgroupMaxSize": 128,
        "isFallbackAdapter": False,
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
        "maxBindingsPerBindGroup": 4294967295,
        "maxBufferSize": 2147483644,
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
        "maxStorageBufferBindingSize": 2147483644,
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
        "maxUniformBufferBindingSize": 2147483644,
        "maxUniformBuffersPerShaderStage": 12,
        "maxVertexAttributes": 31,
        "maxVertexBufferArrayStride": 2048,
        "maxVertexBuffers": 8,
        "minStorageBufferOffsetAlignment": 32,
        "minUniformBufferOffsetAlignment": 256,
    },
}


def webgpu_report(app: Path, prefs: Mapping[str, object]) -> object:
    result = run_browser(
        app,
        variables={},
        page=WEBGPU_PAGE,
        wait_for=WEBGPU_REPORT,
        steps=None,
        prefs=prefs,
    )
    return result.reports[WEBGPU_REPORT]
