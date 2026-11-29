import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import path from "node:path";
import { pathToFileURL } from "node:url";

const [rendererRoot, assetsRoot, output, chromePath, thresholdArgument] = process.argv.slice(2);
const maxOutsideFraction = Number(thresholdArgument);
assert(Number.isFinite(maxOutsideFraction) && maxOutsideFraction > 0 && maxOutsideFraction <= 1);
const rendererRevision = "35f36a9a5469c6da73dc639fa3f013b11f8398d1";
const requireFixture = createRequire(path.join(rendererRoot, "package.json"));
const dependency = (name) => import(pathToFileURL(requireFixture.resolve(name)).href);
const { chromium } = requireFixture("playwright");
const [{ decode, encode }, { default: pixelmatch }] = await Promise.all([
    dependency("fast-png"), dependency("pixelmatch"),
]);
const spec = JSON.parse(await fs.readFile(path.join(output, "capture-spec.json"), "utf8"));
assert.deepEqual(spec.models.map(model => model.name).sort(), ["DamagedHelmet", "FlightHelmet"],
    "The acceptance fixture must contain both pinned helmets exactly once");
const html = `<!doctype html><meta charset="utf-8"><title>Khronos IBL comparison</title>
<canvas></canvas>
<script type="importmap">{"imports":{"gl-matrix":"/gl-matrix/esm/index.js"}}</script>
<script type="module">
import { mat4 } from "gl-matrix";
import { GltfView, GltfState } from "/dist/gltf-viewer.module.js";
window.captureModel = async (model, spec, coreFallback) => {
    const canvas = document.querySelector("canvas");
    [canvas.width, canvas.height] = spec.size;
    const gl = canvas.getContext("webgl2", {alpha:true, antialias:false, preserveDrawingBuffer:true});
    if (!gl) throw new Error("The browser did not provide WebGL2");
    const view = new GltfView(gl);
    const loader = view.createResourceLoader(options => options.onModuleLoaded(null));
    const state = view.createState();
    state.environment = await loader.loadEnvironment("/resources/" + spec.environment);
    state.gltf = await loader.loadGltf("/resources/" + model.path, undefined, false);
    const extension = "KHR_materials_transmission";
    const transmissionMaterials = state.gltf.materials.filter(material => material.extensions?.[extension]);
    if (coreFallback) {
        if (transmissionMaterials.length !== 1 || transmissionMaterials[0].name !== "LensesMat") {
            throw new Error("Unexpected FlightHelmet transmission material inventory");
        }
        // The renderer sorts drawables by the presence of the extension before looking at shader flags.
        // Remove it only from this diagnostic renderer state so the lens uses the core opaque draw path.
        delete transmissionMaterials[0].extensions[extension];
        state.renderingParameters.enabledExtensions[extension] = false;
    }
    state.sceneIndex = state.gltf.scene ?? 0;
    state.gltf.scenes[state.sceneIndex].applyTransformHierarchy(state.gltf);
    const eye = mat4.lookAt(mat4.create(), model.eye, model.center, [0,1,0]);
    mat4.invert(state.userCamera.transform, eye);
    state.userCamera.setVerticalFoV(model.fov_y_degrees * Math.PI / 180);
    state.userCamera.perspective.aspectRatio = canvas.width / canvas.height;
    state.userCamera.perspective.znear = model.near;
    state.userCamera.perspective.zfar = model.far;
    state.userCamera.enforceAspectRatio = true;
    const draw = async () => {
        view.renderFrame(state, canvas.width, canvas.height);
        await new Promise(requestAnimationFrame);
        view.renderFrame(state, canvas.width, canvas.height);
        return canvas.toDataURL("image/png").split(",")[1];
    };
    const parameters = state.renderingParameters;
    parameters.useIBL = true;
    parameters.usePunctual = false;
    parameters.useDirectionalLightsWithDisabledIBL = false;
    parameters.iblIntensity = spec.ibl_intensity;
    parameters.environmentRotation = spec.environment_rotation_degrees;
    parameters.exposure = spec.exposure;
    parameters.toneMap = GltfState.ToneMaps[spec.tone_map];
    parameters.internalMSAA = 1;
    state.internalMSAA = 1;
    parameters.renderEnvironmentMap = true;
    parameters.blurEnvironmentMap = false;
    const color = await draw();
    parameters.renderEnvironmentMap = false;
    parameters.clearColor = [0,0,0,0];
    const mask = await draw();
    const debug = gl.getExtension("WEBGL_debug_renderer_info");
    const gpu = gl.getParameter(debug ? debug.UNMASKED_RENDERER_WEBGL : gl.RENDERER);
    return { color, mask, gpu, contextAntialias: gl.getContextAttributes().antialias,
        transmissionMaterials: transmissionMaterials.map(material => material.name) };
};
</script>`;

const routes = new Map([
    ["/dist/", path.join(rendererRoot, "dist")],
    ["/libs/", path.join(rendererRoot, "dist", "libs")],
    ["/gl-matrix/", path.join(rendererRoot, "node_modules", "gl-matrix")],
    ["/assets/images/", path.join(rendererRoot, "assets", "images")],
    ["/resources/", assetsRoot],
]);
const contentTypes = {
    ".js": "text/javascript", ".json": "application/json", ".gltf": "model/gltf+json",
    ".png": "image/png", ".jpg": "image/jpeg", ".wasm": "application/wasm",
};
const server = createServer(async (req, res) => {
    try {
        const request = new URL(req.url, "http://127.0.0.1");
        if (request.pathname === "/") {
            res.setHeader("Content-Type", "text/html; charset=utf-8");
            res.end(html);
            return;
        }
        const route = [...routes].find(([prefix]) => request.pathname.startsWith(prefix));
        if (route) {
            const [prefix, root] = route;
            const file = path.resolve(root, decodeURIComponent(request.pathname.slice(prefix.length)));
            const name = path.relative(root, file);
            if (name && !name.startsWith("..") && !path.isAbsolute(name)) {
                const bytes = await fs.readFile(file);
                res.setHeader("Content-Type", contentTypes[path.extname(file)] ?? "application/octet-stream");
                res.end(bytes);
                return;
            }
        }
    } catch (error) {
        if (error.code !== "ENOENT") console.error(error.message);
    }
    res.writeHead(404).end();
});
await new Promise((resolve, reject) => server.once("error", reject).listen(0, "127.0.0.1", resolve));
let browser;
let browserVersion;
const referenceDevices = new Set();
const sourceTransmissionMaterials = {};
try {
    browser = await chromium.launch({ executablePath: chromePath, headless: true, args: ["--use-angle=d3d11"] });
    browserVersion = browser.version();
    const page = await browser.newPage({ viewport: { width: spec.size[0], height: spec.size[1] } });
    for (const model of spec.models) {
        for (const coreFallback of (model.name === "FlightHelmet" ? [false, true] : [false])) {
            const reference = coreFallback ? "khronos-core-fallback" : "khronos";
            await page.goto(`http://127.0.0.1:${server.address().port}/`);
            await page.waitForFunction(() => typeof window.captureModel === "function");
            const result = await page.evaluate(
                ({ model, spec, coreFallback }) => window.captureModel(model, spec, coreFallback),
                { model, spec, coreFallback },
            );
            assert.equal(result.contextAntialias, false, `${model.name}: the WebGL context enables antialiasing`);
            referenceDevices.add(result.gpu);
            if (!coreFallback) sourceTransmissionMaterials[model.name] = result.transmissionMaterials;
            for (const kind of ["color", "mask"]) {
                await fs.writeFile(path.join(output, `${model.name}-${reference}-${kind}.png`), Buffer.from(result[kind], "base64"));
            }
        }
    }
} finally {
    await browser?.close();
    await new Promise((resolve) => server.close(resolve));
}

async function readPng(name) {
    const image = decode(await fs.readFile(path.join(output, name + ".png")));
    assert.deepEqual([image.width, image.height], spec.size, name);
    assert.equal(image.depth, 8, name);
    assert(image.channels === 3 || image.channels === 4, name);
    const data = Uint8Array.from({ length: image.width * image.height * 4 }, (_, i) => {
        const channel = i % 4;
        if (image.channels === 3 && channel === 3) return 255;
        return image.data[Math.floor(i / 4) * image.channels + channel];
    });
    return { width: image.width, height: image.height, data, channels: 4 };
}

const fullKhronos = [];
const coreGltf = [];
const colorThreshold = 0.1;
const erosion = 2;
const minSilhouetteIou = 0.98;
const historicalFullLimit = 0.03;
async function compareModel(model, referenceLabel, comparison) {
    const reference = await readPng(`${model.name}-${referenceLabel}-color`);
    const refMask = await readPng(`${model.name}-${referenceLabel}-mask`);
    const { width, height } = reference;
    assert(refMask.data.some((value, i) => i % 4 === 3 && value === 0), `${model.name}: no transparent reference background`);
    for (const graph of ["forward", "deferred"]) {
        const candidate = await readPng(`${model.name}-${graph}-color`);
        const candidateMask = await readPng(`${model.name}-${graph}-mask`);
        const covered = (i) => refMask.data[i * 4 + 3] > 127 && candidateMask.data[i * 4] > 127;
        const [maskedReference, maskedCandidate] = [reference, candidate].map(() => new Uint8Array(width * height * 4));
        let intersection = 0, union = 0, interior = 0;
        for (let y = 0; y < height; y++) {
            for (let x = 0; x < width; x++) {
                const i = y * width + x;
                if (refMask.data[i * 4 + 3] > 127 || candidateMask.data[i * 4] > 127) union++;
                if (!covered(i)) continue;
                intersection++;
                if (x < erosion || y < erosion || x >= width - erosion || y >= height - erosion) continue;
                let inside = true;
                for (let dy = -erosion; dy <= erosion && inside; dy++) {
                    for (let dx = -erosion; dx <= erosion; dx++) {
                        if (!covered(i + dy * width + dx)) { inside = false; break; }
                    }
                }
                if (!inside) continue;
                interior++;
                maskedReference.set(reference.data.subarray(i * 4, i * 4 + 4), i * 4);
                maskedCandidate.set(candidate.data.subarray(i * 4, i * 4 + 4), i * 4);
            }
        }
        assert(interior >= 1000, `${model.name}/${graph}: no model interior mask`);
        const diff = new Uint8Array(width * height * 4);
        const pixels = pixelmatch(maskedReference, maskedCandidate, diff, width, height, {
            includeAA:true, threshold:colorThreshold, diffMask:true,
        });
        const diffLabel = referenceLabel === "khronos" ? "diff" : "core-fallback-diff";
        await fs.writeFile(path.join(output, `${model.name}-${graph}-${diffLabel}.png`),
            encode({ width, height, data:diff, channels:4 }));
        const silhouetteIou = intersection / union;
        const outsideFraction = pixels / interior;
        comparison.push({ model:model.name, graph, reference:referenceLabel, interior_pixels:interior,
            silhouette_iou:silhouetteIou, outside_pixels:pixels, outside_fraction:outsideFraction });
    }
}
const withinLimit = (result, limit) =>
    result.silhouette_iou >= minSilhouetteIou && result.outside_fraction <= limit;
for (const model of spec.models) {
    const original = [];
    await compareModel(model, "khronos", original);
    fullKhronos.push(...original);
    if (model.name === "FlightHelmet") {
        await compareModel(model, "khronos-core-fallback", coreGltf);
    } else {
        coreGltf.push(...original);
    }
}
assert.deepEqual(sourceTransmissionMaterials, { DamagedHelmet:[], FlightHelmet:["LensesMat"] },
    "Unexpected transmission material inventory in the original references");
const results = coreGltf.map(result => ({ ...result, passed:withinLimit(result, maxOutsideFraction) }));
const passed = results.every(result => result.passed);
await fs.writeFile(path.join(output, "comparison-report.json"), JSON.stringify({
    schema_version:2, status:passed ? "passed" : "over_tolerance", renderer_revision:rendererRevision,
    chromium_version:browserVersion, reference_adapters:[...referenceDevices], engine_adapter:spec.engine_adapter,
    reference_webgl_antialias:false, reference_internal_samples:1,
    reference_output_transfer:"gamma 2.2", engine_output_transfer:"sRGB",
    reference_environment_background_blur:false,
    reference_transmission_materials:sourceTransmissionMaterials,
    color_threshold:colorThreshold, mask_erosion_px:erosion, min_silhouette_iou:minSilhouetteIou,
    acceptance_scope:"core_gltf", max_outside_fraction:maxOutsideFraction, core_gltf_results:results,
    full_khronos_diagnostic:{
        historical_max_outside_fraction:historicalFullLimit,
        results:fullKhronos.map(result => ({ ...result, within_historical_limit:withinLimit(result, historicalFullLimit) })),
    },
    capture:spec,
}, null, 2) + "\n");
if (!passed) process.exitCode = 1;
