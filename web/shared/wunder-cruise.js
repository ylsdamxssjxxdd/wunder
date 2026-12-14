import {
  hullVertex, hullFragment, seaVertex, seaFragment, tileVertex, tileFragment, wakeVertex, wakeFragment,
} from "./wunder-cruise-shaders.js?v=20261213-01";

// The film's model space is 200 units long. Here one world unit is 100 film units.
const SEA_LEVEL = -.46;
const CRUISE_SPEED = .72;
const TILE_PITCH = .215;
const LIFT_SECONDS = 2.15;
const SEGMENTS = 96;
const HISTORY = 24;
const POSE_PERIOD = 85;
const TAU = Math.PI * 2;

export const CRUISE_VIEW = [-.67, .69, -.31];
export const CRUISE_DISTANCE = 9.6;

export function createCruiseHull(THREE, gltf, bakedAO) {
  const { scene, parser } = gltf;
  const meshes = [];
  scene.updateMatrixWorld(true);
  scene.traverse((node) => {
    if (!node.isMesh || !node.geometry.attributes.position || !node.geometry.attributes.normal) return;
    meshes.push({ node, part: parser.associations.get(node)?.meshes ?? 0 });
  });
  // Match mesh.py's ordering for the film's vertex occlusion and part palette.
  meshes.sort((a, b) => a.part - b.part);
  const vertexCount = meshes.reduce((n, { node }) => n + node.geometry.attributes.position.count, 0);
  const indexCount = meshes.reduce((n, { node }) => n + (node.geometry.index?.count ?? node.geometry.attributes.position.count), 0);
  if (!vertexCount) throw new Error("empty-model");
  const useAO = bakedAO?.length === vertexCount && meshes.every(({ part }, i) => part === i);
  const info = new Float32Array(vertexCount * 2);
  const positions = new Float32Array(vertexCount * 3);
  const normals = new Float32Array(vertexCount * 3);
  const indices = new Uint32Array(indexCount);
  const point = new THREE.Vector3();
  const normalMatrix = new THREE.Matrix3();
  const bounds = new THREE.Box3();
  let vertex = 0;
  let element = 0;
  for (const { node, part } of meshes) {
    const { position, normal } = node.geometry.attributes;
    normalMatrix.getNormalMatrix(node.matrixWorld);
    for (let i = 0; i < position.count; i++) {
      const slot = vertex + i;
      point.fromBufferAttribute(position, i).applyMatrix4(node.matrixWorld);
      bounds.expandByPoint(point);
      point.toArray(positions, slot * 3);
      point.fromBufferAttribute(normal, i).applyNormalMatrix(normalMatrix).toArray(normals, slot * 3);
      info[slot * 2] = useAO ? bakedAO[slot] / 255 : .54;
      info[slot * 2 + 1] = part;
    }
    const index = node.geometry.index;
    for (let i = 0, count = index?.count ?? position.count; i < count; i++) {
      indices[element++] = vertex + (index ? index.getX(i) : i);
    }
    vertex += position.count;
  }
  const center = bounds.getCenter(point);
  const size = bounds.getSize(new THREE.Vector3());
  const extent = Math.max(size.x, size.y, size.z);
  if (!Number.isFinite(extent) || extent <= 0) throw new Error("empty-model");
  const scale = 2 / extent;
  const tips = [new THREE.Vector3(Infinity, 0, 0), new THREE.Vector3(Infinity, 0, 0)];
  const edge = size.z * scale / 2 - .01;
  for (let i = 0; i < positions.length; i += 3) {
    const x = positions[i] = (positions[i] - center.x) * scale;
    const y = positions[i + 1] = (positions[i + 1] - center.y) * scale;
    const z = positions[i + 2] = (positions[i + 2] - center.z) * scale;
    // As in the film, use the trailing vertex within one film unit of each wing edge.
    if (Math.abs(z) > edge && x < tips[Number(z > 0)].x) tips[Number(z > 0)].set(x, y, z);
  }
  if (!tips.every(tip => Number.isFinite(tip.x))) throw new Error("missing-wing-tips");
  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute("position", new THREE.BufferAttribute(positions, 3));
  geometry.setAttribute("normal", new THREE.BufferAttribute(normals, 3));
  geometry.setAttribute("hullInfo", new THREE.BufferAttribute(info, 2));
  geometry.setIndex(new THREE.BufferAttribute(indices, 1));
  const material = new THREE.ShaderMaterial({
    vertexShader: hullVertex,
    fragmentShader: hullFragment,
    side: THREE.DoubleSide,
    toneMapped: false,
  });
  const hull = new THREE.Mesh(geometry, material);
  hull.name = "wunder-cruise-hull";
  return { hull, tips };
}

function createWhiteSea(THREE, camera, scene) {
  const sea = new THREE.Mesh(new THREE.PlaneGeometry(2, 2), new THREE.ShaderMaterial({
    vertexShader: seaVertex,
    fragmentShader: seaFragment,
    uniforms: {
      cameraToWorld: { value: camera.matrixWorld },
      projectionInverse: { value: camera.projectionMatrixInverse },
      travel: { value: 0 },
      seaLevel: { value: SEA_LEVEL },
      tilePitch: { value: TILE_PITCH },
    },
    depthTest: false,
    depthWrite: false,
    toneMapped: false,
  }));
  sea.frustumCulled = false;
  sea.renderOrder = -10;
  sea.name = "wunder-white-sea";
  scene.add(sea);
  return sea;
}

// Just the near strip of the film's hex field needs real geometry. Its rows
// are staggered by half a pitch, exactly like hexSeam in the sea shader.
function createLift(THREE, scene) {
  const rowPitch = TILE_PITCH * Math.sqrt(3) / 2;
  const columns = Math.ceil(LIFT_SECONDS * CRUISE_SPEED / TILE_PITCH) + 1;
  const tile = new THREE.CylinderGeometry(1, 1, .075, 6);
  const material = new THREE.ShaderMaterial({
    vertexShader: tileVertex,
    fragmentShader: tileFragment,
    toneMapped: false,
  });
  const tiles = new THREE.InstancedMesh(tile, material, columns * 3);
  tiles.name = "wunder-skim";
  tiles.frustumCulled = false;
  tiles.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
  const pose = new THREE.Object3D();
  scene.add(tiles);
  return (clock, travel, seaLevel, tip) => {
    tiles.count = 0;
    if (!skim(clock) && !skim(clock - LIFT_SECONDS)) return;
    const row = Math.round(tip.z / rowPitch);
    for (let j = row - 1; j <= row + 1; j++) {
      const z = rowPitch * j;
      const strength = Math.max(0, 1 - ((z - tip.z) / .25) ** 2);
      const stagger = TILE_PITCH * .5 * (j % 2);
      const head = Math.floor((tip.x + travel - stagger) / TILE_PITCH);
      for (let k = head; k > head - columns; k--) {
        const x = k * TILE_PITCH + stagger - travel;
        const age = (tip.x - x) / CRUISE_SPEED;
        const contact = smooth((skim(clock - age) - .82) / .18);
        const lift = strength * contact * Math.sin(Math.PI * Math.min(1, age / LIFT_SECONDS)) ** 2;
        if (lift < .015) continue;
        pose.position.set(x, seaLevel + lift * .2, z);
        pose.rotation.x = lift * .36 * (j % 2 ? 1 : -1);
        pose.scale.setScalar(TILE_PITCH * .55 * Math.min(1, lift * 5));
        pose.updateMatrix();
        tiles.setMatrixAt(tiles.count++, pose.matrix);
      }
    }
    if (tiles.count) tiles.instanceMatrix.needsUpdate = true;
  };
}

function smooth(x) {
  const u = Math.min(1, Math.max(0, x));
  return u * u * (3 - 2 * u);
}

// A single starboard skim, followed by a long stretch of level flight.
function skim(t) {
  return smooth((t - 9) / 3) * smooth((22 - t) / 3);
}

export function createCruise(THREE, scene, camera, { hull, tips }) {
  const sea = createWhiteSea(THREE, camera, scene);
  const lift = createLift(THREE, scene);
  const stride = (SEGMENTS + 1) * 2;
  const geometry = new THREE.BufferGeometry();
  const positions = new Float32Array(stride * 2 * 3);
  const uv = new Float32Array(stride * 2 * 2);
  const triangles = new Uint16Array(SEGMENTS * 2 * 6);
  for (let wing = 0; wing < 2; wing++) {
    for (let step = 0; step <= SEGMENTS; step++) {
      const index = wing * stride + 2 * step;
      uv.set([step / SEGMENTS, -1, step / SEGMENTS, 1], index * 2);
      if (step < SEGMENTS) triangles.set([index, index + 2, index + 1, index + 1, index + 2, index + 3], (wing * SEGMENTS + step) * 6);
    }
  }
  const attribute = new THREE.BufferAttribute(positions, 3).setUsage(THREE.DynamicDrawUsage);
  geometry.setAttribute("position", attribute);
  geometry.setAttribute("uv", new THREE.BufferAttribute(uv, 2));
  geometry.setIndex(new THREE.BufferAttribute(triangles, 1));
  const wake = new THREE.Mesh(geometry, new THREE.ShaderMaterial({
    vertexShader: wakeVertex,
    fragmentShader: wakeFragment,
    transparent: true,
    depthWrite: false,
    side: THREE.DoubleSide,
    toneMapped: false,
  }));
  wake.name = "wunder-wing-wakes";
  wake.frustumCulled = false;
  scene.add(hull, wake);

  const rotation = new THREE.Euler(0, 0, 0, "YXZ");
  const point = new THREE.Vector3();
  const tangent = new THREE.Vector3();
  const edgePoint = new THREE.Vector3();
  const next = new THREE.Vector3();
  const across = new THREE.Vector3();
  const phaseScale = TAU / POSE_PERIOD;
  const bank = phase => .105 + .074 * Math.sin(2 * phase) + .032 * Math.sin(5 * phase);
  const pitch = phase => .035 + .018 * Math.sin(3 * phase);
  const heading = phase => .042 * Math.sin(phase);
  // Lower the hull smoothly until the same wingtip touches, without moving the orbit pivot.
  const height = (phase, lean) => {
    const tip = tips[1];
    const angle = pitch(phase);
    const bankedY = Math.cos(.572) * (tip.x * Math.sin(angle) + tip.y * Math.cos(angle)) - tip.z * Math.sin(.572);
    return .042 * Math.sin(3 * phase) * (1 - lean) + (SEA_LEVEL + .004 - bankedY) * lean;
  };
  let clock = 0;
  let travel = 0;
  const sample = (target, tip, age, currentHeight) => {
    const phase = phaseScale * (clock - age);
    const lean = skim(clock - age);
    rotation.set(bank(phase) * (1 - lean) + .572 * lean, heading(phase), pitch(phase));
    target.copy(tip).applyEuler(rotation);
    target.x -= age * CRUISE_SPEED;
    target.y += height(phase, lean) - currentHeight;
  };
  return (delta) => {
    clock = (clock + delta) % POSE_PERIOD;
    // Advance a tile phase rather than accumulating far-from-origin coordinates.
    travel = (travel + delta * CRUISE_SPEED) % TILE_PITCH;
    const phase = clock * phaseScale;
    const lean = skim(clock);
    hull.rotation.set(bank(phase) * (1 - lean) + .572 * lean, heading(phase), pitch(phase), "YXZ");
    const currentHeight = height(phase, lean);
    sea.material.uniforms.travel.value = travel;
    sea.material.uniforms.seaLevel.value = SEA_LEVEL - currentHeight;
    lift(clock, travel, sea.material.uniforms.seaLevel.value, point.copy(tips[1]).applyQuaternion(hull.quaternion));
    // The camera is ship-relative and always looks through the hull's origin.
    for (let wing = 0; wing < 2; wing++) {
      const tip = tips[wing];
      sample(point, tip, 0, currentHeight);
      for (let step = 0; step <= SEGMENTS; step++) {
        const age = step / SEGMENTS;
        sample(next, tip, (step + 1) / SEGMENTS * HISTORY, currentHeight);
        across.subVectors(camera.position, point).cross(tangent.subVectors(next, point)).normalize();
        const width = .016 + .044 * age;
        const slot = (wing * stride + step * 2) * 3;
        edgePoint.copy(point).addScaledVector(across, -width).toArray(positions, slot);
        edgePoint.copy(point).addScaledVector(across, width).toArray(positions, slot + 3);
        point.copy(next);
      }
    }
    attribute.needsUpdate = true;
  };
}
