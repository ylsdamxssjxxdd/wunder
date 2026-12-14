// Promotion film material in its 200-unit model space. See docs/宣传片/制作脚本/ship.frag.
export const hullVertex = `
attribute vec2 hullInfo;
varying vec3 surface, localNormal, worldPoint, worldNormal, bow;
varying float occlusion, part;
void main() {
  surface = position * 100.;
  localNormal = normal;
  vec4 point = modelMatrix * vec4(position, 1.);
  worldPoint = point.xyz;
  worldNormal = mat3(modelMatrix) * normal;
  bow = mat3(modelMatrix) * vec3(1., 0., 0.);
  occlusion = hullInfo.x;
  part = hullInfo.y;
  gl_Position = projectionMatrix * viewMatrix * point;
}`;

export const hullFragment = `
varying vec3 surface, localNormal, worldPoint, worldNormal, bow;
varying float occlusion, part;
float rand(vec2 s){vec3 a=fract(s.xyx*.1031);a+=dot(a,a.yzx+33.33);return fract((a.x+a.y)*a.z);}
// Armour colour comes from a single coarse and a single fine plate pattern.
float paintLayer(vec2 uv,float pitch,float groove) {
    vec2 tile=uv*pitch;
    tile.x+=.47*floor(tile.y);
    vec2 cell=fract(tile);
    vec2 footprint=max(fwidth(uv*pitch),vec2(.0008));
    vec2 edge=min(cell,1.-cell);
    vec2 seam=1.-smoothstep(vec2(groove*.49),vec2(groove)+footprint,edge);
    float fade=1.-smoothstep(.067,.33,max(footprint.x,footprint.y));
    float shade=.23*(rand(floor(tile))-.5)-.32*max(seam.x,seam.y);
    return 1.+fade*shade;
}

float armourLayers(vec3 surface,vec3 local,float distanceToEye) {
    vec3 sides=pow(abs(local),vec3(4.));
    sides/=max(dot(sides,vec3(1.)),.0001);
    float largePlate=dot(sides,vec3(paintLayer(surface.yz,.29,.012),
                                  paintLayer(surface.xz,.34,.013),
                                  paintLayer(surface.xy,.28,.012)));
    float closeSeams=paintLayer(vec2(surface.x+.37*surface.y,surface.z+surface.y),1.9,.025);
    return largePlate*mix(1.,closeSeams,.47*exp(-distanceToEye*.007));
}

// Organized strips of inset windows, sampled in local coordinates so they travel with the ship.
vec3 windowStrip(vec2 uv, float seed) {
    vec2 row=floor(uv);
    vec2 aa=clamp(fwidth(uv),vec2(.007),vec2(.48));
    uv.x+=.47*mod(row.y,2.);
    vec2 id=floor(uv);
    vec2 cell=abs(fract(uv)-.5);
    vec2 edges=vec2(1.)-smoothstep(vec2(.226,.107)-aa*.24,vec2(.226,.107)+aa*.64,cell);
    float gap=step(.93,mod(id.x+id.y*2.,8.));
    float pattern=step(.44,rand(id+seed))*gap;
    float fade=1.-smoothstep(.19,.61,max(aa.x,aa.y));
    return mix(vec3(.76,1.20,1.57),vec3(1.62,1.18,.64),step(.76,rand(id+2.*seed)))
           * edges.x*edges.y*pattern*fade;
}

void main() {
  vec3 N = normalize(worldNormal), V = normalize(cameraPosition - worldPoint);
  float d = length(cameraPosition - worldPoint) * 100.;
  float nv = dot(N, V);
  if (nv < 0.) N = -N;
  nv = abs(nv);
  vec3 L = normalize(vec3(.47, .73, -.54));
  float lam = dot(N, L), spec = max(0., dot(reflect(-L,N),V));
  float x = surface.x, y = surface.y, z = abs(surface.z);
  int id = int(part + .5);
  vec3 white = vec3(.81,.86,.99), steel = vec3(.455,.493,.644), dark = vec3(.162,.174,.235);
  vec3 red = vec3(.8,.155,.09), gold = vec3(.99,.61,.17), coral = vec3(.85,.305,.175);
  vec3 A = steel;
  if (id == 1 || id == 2) {
    A = z > 44. ? steel : white*.81;
    if (y < -4.) A = dark;
    if (z > 60. && x > 57.) A = red;
    if (z > 47. && z < 50.) A = gold;
    if (z < 20.) A = y > 6. ? white : steel*.66;
    if (abs(x-55.) < .45) A = gold;
  } else if (id == 3) {
    A = z > 66. ? steel : steel*.64;
    if (z > 70. && x < 36.) A = red;
    if (x < 28.) A = gold;
  } else if (id == 4) {
    A = coral;
  } else if (id < 13) {
    A = (id == 6 || id == 8 || id == 9 || id == 11) ? dark : white;
  } else if (id < 16) {
    A = mix(white, steel, .42);
    if (id == 15 || y < -7.8) A = dark*1.55;
    if (abs(y+6.) < .5) A = gold;
    if (x < -35.) A = y > -7.2 ? coral : white;
    if (x < -66.) A = dark*1.42;
    if (x < -83.) A = gold;
  } else {
    if (z < 8.) {
      A = y > -3.5 ? coral : steel;
      if (y < -8.) A = white*.85;
      if (y < -10.) A = red;
      if (z < 1.6 && y > -4.) A = gold;
    } else {
      A = y > 0. ? steel : dark*1.35;
      if (y > 10.) A = white;
      if (y > 6. && y < 7.) A = red;
      if (y < -9.5 && x > 36.) A = gold;
      if (x < 11.) A = white*.9;
      if (x > 66. && y < 6.) A = red;
    }
    if (id == 17) A = z > 11. ? dark : steel;
    if (x > 72. && z < 8.) A = red*.94;
    if (x > 85.) A = dark*1.22;
  }
  vec3 local = normalize(localNormal);
  A *= armourLayers(surface, local, d);
  float occ = occlusion;
  float coarseScatter=pow(max(0.,(lam+.32)/1.32),1.28);
  float skyExposure=.48+.32*clamp(N.y*.5+.5,0.,1.);
  float cavity=.32+.68*clamp(occ,0.,1.);
  vec3 heavyFill=vec3(.43,.50,.62)*skyExposure;
  vec3 broadKey=vec3(1.03,.91,.79)*coarseScatter*.77;
  float rim=pow(max(0.,1.-nv),2.8);
  vec3 col=(A*(heavyFill+broadKey)+vec3(.008,.009,.013))*cavity;
  // A softbox key and a cool edge strip show the curvature without mirror-hot glints.
  float softbox=pow(spec,13.)*.175+pow(spec,3.7)*.055;
  vec3 backLight=normalize(vec3(-.60,.48,.66));
  float edgeRibbon=pow(max(dot(reflect(-backLight,N),V),0.),8.);
  float chambers=.25+.75*pow(max(occ,0.),.75);
  col+=vec3(1.16,1.02,.86)*softbox*chambers;
  col+=vec3(.40,.59,.85)*edgeRibbon*.185*chambers;
  col+=vec3(.16,.22,.32)*rim*cavity*(.22+.33*abs(N.z));

  // Large neutral fill from the nose direction reveals front-facing armour.
  vec3 forward=normalize(bow);
  float frontal=smoothstep(.36,.91,dot(V,forward));
  float bounce=frontal*(.24+.76*pow(nv,.86));
  col+=A*vec3(.65,.72,.79)*bounce*(.50+.50*cavity);
  col+=vec3(.142,.165,.194)*frontal*pow(nv,1.7)*cavity*.56;

  vec3 facings=pow(abs(local),vec3(4.));
  facings/=max(dot(facings,vec3(1.)),.0001);
  vec3 upperWindows=windowStrip(vec2(surface.x*.68,surface.z*.67),41.);
  vec3 sideWindows=windowStrip(vec2(surface.x*.91,surface.y*1.48),76.);
  vec3 bowWindows=windowStrip(vec2(surface.z*1.06,surface.y*1.39),112.);
  float upperDeck=(.76+.24*step(0.,local.y))*mix(.64,1.,smoothstep(15.,51.,z));
  float sideDeck=.60+.40*smoothstep(-6.,3.,y);
  vec3 emitWindows=upperWindows*(facings.y*upperDeck)+sideWindows*(facings.z*sideDeck)+bowWindows*(facings.x*.72);
  col+=emitWindows*.94*(.52+.48*cavity);

  // The film's display-space highlight rolloff and cool black lift.
  col = min(max(col, 0.), vec3(.86)) + .14 * (1. - exp(-max(col-.86, 0.)*7.14));
  col = vec3(.008,.015,.034) + vec3(.992,.985,.966)*col;
  gl_FragColor = vec4(clamp(((col-.45)*1.054+.448)*1.02, 0., 1.), 1.);
}`;

export const seaVertex = `
varying vec2 viewPoint;
void main() {
  viewPoint = position.xy;
  gl_Position = vec4(position.xy, .99999, 1.);
}`;

export const seaFragment = `
uniform mat4 cameraToWorld, projectionInverse;
uniform float travel, seaLevel, tilePitch;
varying vec2 viewPoint;

float hexSeam(vec2 p) {
  vec2 k = vec2(1., 1.7320508);
  vec2 a = mod(p, k) - .5*k, b = mod(p - .5*k, k) - .5*k;
  vec2 q = abs(dot(a,a) < dot(b,b) ? a : b);
  return .5 - max(q.x, dot(q, vec2(.5,.8660254)));
}

float shade(vec2 p, vec2 size) {
  vec2 q = p / size;
  return exp(-dot(q,q));
}

void main() {
  vec4 point = projectionInverse * vec4(viewPoint, 1., 1.);
  vec3 ray = normalize(mat3(cameraToWorld) * point.xyz);
  float reach = (cameraPosition.y - seaLevel) / max(.002, -ray.y);
  vec2 hit = cameraPosition.xz + ray.xz * reach;
  vec2 cells = (hit + vec2(travel,0.)) / tilePitch;
  float footprint = max(length(dFdx(cells)), length(dFdy(cells)));
  float seam = hexSeam(cells);
  float aa = clamp(footprint*.69, .001, .24);
  float joint = clamp((.014-seam)/aa+.5,0.,1.) + clamp((.014+seam)/aa+.5,0.,1.) - 1.;
  joint *= 1. - smoothstep(.16, .60, footprint);
  float haze = smoothstep(6., 19., reach);
  vec3 paper = mix(vec3(.994,.997,1.), vec3(.938,.973,.983), haze*.74);
  paper -= vec3(.157,.132,.104) * max(0., joint-.055) * (1.-.88*haze);
  // Soft contact shading under the hull, with no mirrored surface.
  vec2 underHull = hit + vec2(.14,-.095);
  float shadow = .17 * shade(underHull-vec2(.34,0.), vec2(.62,.27));
  shadow += .065 * shade(underHull-vec2(.43,0.), vec2(.22,.75));
  shadow += .052 * shade(underHull+vec2(.43,0.), vec2(.65,.12));
  paper *= 1. - shadow * exp(-max(0.,-seaLevel-.30));
  vec3 sky = vec3(.966,.988,.993);
  gl_FragColor = vec4(mix(sky, paper, smoothstep(.002,.032,-ray.y)), 1.);
}`;

export const wakeVertex = `
varying vec2 ribbon;
void main() {
  ribbon = uv;
  gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.);
}`;

export const wakeFragment = `
varying vec2 ribbon;
void main() {
  float age = ribbon.x, edge = abs(ribbon.y);
  float beam = exp(-14.*edge*edge), halo = exp(-3.9*edge*edge);
  float fade = exp(-age*1.22) * (1.-smoothstep(.59,1.,age));
  vec3 ink = mix(vec3(.11,.47,.86), vec3(.17,.79,.91), exp(-age*4.4-edge*2.9));
  gl_FragColor = vec4(ink, fade*(.81*beam+.18*halo)*(1.-smoothstep(.78,1.,edge)));
}`;

// Like lifted_cells.frag, keep only a fine bevel and a darker side wall.
export const tileVertex = `
varying vec2 tilePoint;
varying float light;
void main() {
  tilePoint = position.xz;
  light = normalize(mat3(instanceMatrix) * normal).y;
  gl_Position = projectionMatrix * modelViewMatrix * instanceMatrix * vec4(position, 1.);
}`;

export const tileFragment = `
varying vec2 tilePoint;
varying float light;
void main() {
  vec2 p = abs(tilePoint);
  float d = max(p.x, dot(p, vec2(.5,.8660254)));
  float edge = smoothstep(.845 - fwidth(d)*.8, .866, d);
  vec3 face = mix(vec3(.79,.88,.94), vec3(.955,.985,1.), clamp(light,0.,1.));
  gl_FragColor = vec4(mix(face, vec3(.46,.64,.76), .78*edge), 1.);
}`;
