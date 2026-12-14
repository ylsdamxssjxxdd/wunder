import {
  CRUISE_DISTANCE, CRUISE_VIEW, createCruise, createCruiseHull,
} from "./wunder-cruise.js?v=20261213-01";

const MAX_MODEL_BYTES = 64 * 1024 * 1024;
const CRUISE_FRAME_MS = 1000 / 30;
const DEFAULT_MODEL = {
  id: "wunder",
  url: "models/wunder.glb?v=20261108-01",
  ao: "models/wunder-ao.bin?v=20261213-01",
};

/**
 * Mount the bridge's continuous white-sea flight. The viewer owns one WebGL context for
 * its lifetime; changing panels pauses frames without throwing the decoded GLB
 * and GPU resources away. That keeps navigation immediate while producing no
 * background rendering work.
 */
export function mountWunderModelViewer(host, { assetBase = "/third/", labels, model: modelEntry } = {}) {
  const entry = modelEntry || DEFAULT_MODEL;
  const root = document.createElement("div");
  root.className = "wunder-model-viewer";
  root.dataset.model = entry.id || "wunder";
  root.innerHTML = `
    <div class="wunder-model-stage" tabindex="0" role="img"></div>
    <div class="wunder-model-status" role="status" aria-live="polite">
      <span></span><button type="button" hidden></button>
    </div>
    <div class="wunder-model-toolbar">
      <output class="wunder-model-coordinates" data-model-coordinates aria-live="polite"></output>
    </div>
    <div class="wunder-model-brand">AAA wunder 心舰</div>
  `;
  host.replaceChildren(root);

  const stage = root.querySelector(".wunder-model-stage");
  const status = root.querySelector(".wunder-model-status");
  const statusText = status.querySelector("span");
  const retryButton = status.querySelector("button");
  const coordinates = root.querySelector("[data-model-coordinates]");
  const assetUrl = (path) => new URL(path, new URL(assetBase, window.location.href)).href;

  let disposed = false;
  let active = true;
  let renderer = null;
  let controls = null;
  let scene = null;
  let camera = null;
  let cruise = null;
  let observer = null;
  let frame = 0;
  let viewChanged = true;
  let lastFrameAt = 0;
  let nextCruiseAt = 0;
  let coordinateText = "";
  let attempt = 0;
  let loadAbort = null;
  let homePosition = null;
  let hasSize = false;

  const cancelRender = () => {
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
  };
  const canRender = () => active && !disposed && !document.hidden && hasSize && cruise && root.dataset.state === "ready";
  const updateCoordinates = () => {
    if (!coordinates || !camera) return;
    const position = camera.position;
    const nextText = `X ${position.x.toFixed(3)} · Y ${position.y.toFixed(3)} · Z ${position.z.toFixed(3)}`;
    if (nextText === coordinateText) return;
    coordinateText = nextText;
    coordinates.textContent = nextText;
  };
  const render = (time) => {
    frame = 0;
    if (!canRender()) return;
    // Match the film at rest, but respond to orbit and zoom on the very next frame.
    if (viewChanged || time >= nextCruiseAt - 0.5) {
      const delta = lastFrameAt ? Math.min((time - lastFrameAt) / 1000, 0.1) : 0;
      lastFrameAt = time;
      nextCruiseAt = Math.max(time, Math.min(time + CRUISE_FRAME_MS, nextCruiseAt + CRUISE_FRAME_MS));
      if (viewChanged) updateCoordinates();
      viewChanged = false;
      cruise(delta);
      renderer.render(scene, camera);
    }
    if (canRender() && !frame) frame = requestAnimationFrame(render);
  };
  const invalidate = () => {
    viewChanged = true;
    if (canRender() && !frame) frame = requestAnimationFrame(render);
  };
  const setStatus = (key, canRetry = false) => {
    status.hidden = false;
    status.dataset.state = key;
    statusText.textContent = labels[key] || "";
    retryButton.hidden = !canRetry;
  };
  const updateLabels = (next) => {
    labels = next || labels;
    stage.setAttribute("aria-label", labels.modelLabel || "");
    retryButton.textContent = labels.retry || "";
    if (!status.hidden) statusText.textContent = labels[status.dataset.state || "loading"] || "";
  };
  const disposeMaterial = (material) => {
    for (const value of Object.values(material)) {
      if (!value?.isTexture) continue;
      value.dispose();
      value.source?.data?.close?.();
    }
    material.dispose();
  };
  const disposeModel = (object) => {
    const geometries = new Set();
    const materials = new Set();
    object?.traverse((node) => {
      if (node.isInstancedMesh) node.dispose();
      if (node.geometry) geometries.add(node.geometry);
      for (const material of Array.isArray(node.material) ? node.material : [node.material]) {
        if (material) materials.add(material);
      }
    });
    for (const geometry of geometries) geometry.dispose();
    for (const material of materials) disposeMaterial(material);
  };
  const releaseScene = () => {
    cancelRender();
    observer?.disconnect();
    observer = null;
    controls?.dispose();
    controls = null;
    cruise = null;
    lastFrameAt = 0;
    hasSize = false;
    disposeModel(scene);
    homePosition = null;
    renderer?.dispose();
    renderer?.forceContextLoss();
    renderer = null;
    scene = null;
    camera = null;
    stage.replaceChildren();
  };
  const reset = () => {
    if (!camera || !controls || !homePosition) return;
    controls.target.set(0, 0, 0);
    camera.position.copy(homePosition);
    controls.update();
    updateCoordinates();
    invalidate();
  };
  const resize = () => {
    if (!renderer || !camera) return;
    const { width, height } = stage.getBoundingClientRect();
    hasSize = width >= 1 && height >= 1;
    if (!hasSize) {
      cancelRender();
      lastFrameAt = 0;
      return;
    }
    renderer.setSize(width, height, false);
    camera.aspect = width / height;
    // The narrower dimension controls framing on portrait displays too.
    camera.fov = 2 * Math.atan(Math.tan(Math.PI / 10) / Math.min(1, camera.aspect)) * 180 / Math.PI;
    camera.updateProjectionMatrix();
    invalidate();
  };
  const load = async () => {
    const currentAttempt = ++attempt;
    loadAbort?.abort();
    releaseScene();
    root.dataset.state = "loading";
    setStatus("loading");
    const controller = new AbortController();
    loadAbort = controller;
    const timeout = setTimeout(() => controller.abort(), 60000);
    try {
      const [THREE, { OrbitControls }, { GLTFLoader }] = await Promise.all([
        import(/* @vite-ignore */ assetUrl("three/three.module.min.js")),
        import(/* @vite-ignore */ assetUrl("three/OrbitControls.js")),
        import(/* @vite-ignore */ assetUrl("three/GLTFLoader.js")),
      ]);
      if (disposed || currentAttempt !== attempt) return;

      const nextRenderer = new THREE.WebGLRenderer({ antialias: true, alpha: true, powerPreference: "low-power" });
      // The bridge is a dense operations surface; one device pixel per CSS
      // pixel keeps the moving model from competing with navigation rendering.
      nextRenderer.setPixelRatio(1);
      nextRenderer.outputColorSpace = THREE.SRGBColorSpace;
      renderer = nextRenderer;
      stage.append(nextRenderer.domElement);
      scene = new THREE.Scene();
      camera = new THREE.PerspectiveCamera(36, 1, 0.01, 100);
      controls = new OrbitControls(camera, nextRenderer.domElement);
      // Only orbit and dolly. The origin is the ship's pivot on every frame.
      controls.enablePan = false;
      controls.autoRotate = false;
      controls.zoomToCursor = false;
      controls.maxPolarAngle = Math.PI * 0.49;
      controls.minDistance = 1.65;
      controls.maxDistance = CRUISE_DISTANCE * 2.5;
      controls.addEventListener("change", invalidate);
      homePosition = new THREE.Vector3(...CRUISE_VIEW).setLength(CRUISE_DISTANCE);
      reset();
      observer = new ResizeObserver(resize);
      observer.observe(stage);
      nextRenderer.domElement.addEventListener("webglcontextlost", (event) => {
        event.preventDefault();
        if (disposed || event.target !== renderer?.domElement) return;
        ++attempt;
        controller.abort();
        cancelRender();
        root.dataset.state = "error";
        setStatus("unavailable", true);
      });
      resize();

      const request = { signal: controller.signal };
      // Occlusion enhances the panel recesses but must never block the model on a missing asset.
      const ao = entry.ao ? fetch(assetUrl(entry.ao), request)
        .then((res) => res.ok ? res.arrayBuffer() : null)
        .catch(() => null) : null;
      const response = await fetch(assetUrl(entry.url), request);
      if (!response.ok) throw new Error("model-request-failed");
      if (Number(response.headers.get("content-length")) > MAX_MODEL_BYTES) throw new Error("model-too-large");
      const bytes = await response.arrayBuffer();
      if (bytes.byteLength > MAX_MODEL_BYTES) throw new Error("model-too-large");
      if (disposed || currentAttempt !== attempt) return;
      const [gltf, occlusion] = await Promise.all([
        new GLTFLoader().parseAsync(bytes, assetUrl("models/")), ao,
      ]);
      if (disposed || currentAttempt !== attempt) {
        disposeModel(gltf.scene);
        return;
      }
      try {
        const vessel = createCruiseHull(THREE, gltf, occlusion && new Uint8Array(occlusion));
        cruise = createCruise(THREE, scene, camera, vessel);
      } finally {
        // The normalized hull has its own buffers and material.
        disposeModel(gltf.scene);
      }
      status.hidden = true;
      root.dataset.state = "ready";
      resize();
      invalidate();
    } catch {
      if (disposed || currentAttempt !== attempt) return;
      controller.abort();
      const key = renderer ? "loadFailed" : "unavailable";
      releaseScene();
      root.dataset.state = "error";
      setStatus(key, true);
    } finally {
      clearTimeout(timeout);
    }
  };
  const setActive = (nextActive) => {
    const next = Boolean(nextActive);
    if (active === next || disposed) return;
    active = next;
    root.dataset.paused = next ? "false" : "true";
    if (!active) {
      controls && (controls.enabled = false);
      cancelRender();
      lastFrameAt = 0;
      return;
    }
    if (controls) controls.enabled = true;
    resize();
    invalidate();
  };
  const onVisibility = () => {
    if (document.hidden) {
      cancelRender();
      lastFrameAt = 0;
    }
    else invalidate();
  };
  const onKeyDown = (event) => {
    if (event.key.toLowerCase() !== "r" || !active) return;
    event.preventDefault();
    reset();
  };

  retryButton.addEventListener("click", load);
  stage.addEventListener("keydown", onKeyDown);
  document.addEventListener("visibilitychange", onVisibility);
  updateLabels(labels);
  void load();

  return {
    updateLabels,
    setActive,
    get model() { return entry.id || "wunder"; },
    get state() { return root.dataset.state || ""; },
    dispose() {
      if (disposed) return;
      disposed = true;
      ++attempt;
      loadAbort?.abort();
      document.removeEventListener("visibilitychange", onVisibility);
      cancelRender();
      releaseScene();
      root.remove();
    },
  };
}
