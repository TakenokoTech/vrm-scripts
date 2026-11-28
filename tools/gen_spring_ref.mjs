// Generates reference spring trajectories from @pixiv/three-vrm-springbone (the real runtime library).
// usage: node gen_spring_ref.mjs <model.json> <job.json> <out.json>
// env: THREE_VRM_SPRINGBONE (path to three-vrm-springbone.module.js), THREE (path to three.module.js)
import fs from 'fs';
const THREE = await import(process.env.THREE);
const SB = await import(process.env.THREE_VRM_SPRINGBONE);
const [, , modelP, jobP, outP] = process.argv;
const model = JSON.parse(fs.readFileSync(modelP)), job = JSON.parse(fs.readFileSync(jobP));
const objs = model.nodes.map((n) => {
  const o = new THREE.Object3D(); o.name = n.name;
  if (n.translation) o.position.fromArray(n.translation);
  if (n.rotation) o.quaternion.fromArray(n.rotation);
  if (n.scale) o.scale.fromArray(n.scale);
  o.updateMatrix(); return o;
});
model.nodes.forEach((n, i) => (n.children || []).forEach((c) => objs[i].add(objs[c])));
const root = objs[0]; // single-root fixture
const ext = model.extensions.VRMC_springBone;
const colliders = ext.colliders.map((c) => {
  const s = new SB.VRMSpringBoneColliderShapeSphere({ offset: new THREE.Vector3().fromArray(c.shape.sphere.offset ?? [0, 0, 0]), radius: c.shape.sphere.radius });
  const col = new SB.VRMSpringBoneCollider(s); objs[c.node].add(col); return col;
});
const groups = ext.colliderGroups.map((g) => ({ colliders: g.colliders.map((i) => colliders[i]) }));
const mgr = new SB.VRMSpringBoneManager();
const ov = job.overrides ?? [];
ext.springs.forEach((sp) => {
  const rootName = model.nodes[sp.joints[0].node].name;
  const o = ov.filter((x) => rootName.includes(x.match));
  for (let i = 0; i + 1 < sp.joints.length; i++) {
    const j = sp.joints[i];
    const st = { hitRadius: j.hitRadius, dragForce: j.dragForce, gravityPower: j.gravityPower, stiffness: j.stiffness, gravityDir: j.gravityDir ? new THREE.Vector3().fromArray(j.gravityDir) : undefined };
    const joint = new SB.VRMSpringBoneJoint(objs[j.node], objs[sp.joints[i + 1].node], st, (sp.colliderGroups ?? []).map((g) => groups[g]));
    for (const x of o) { joint.settings.stiffness *= x.stiffness_scale ?? 1; joint.settings.dragForce = x.drag; joint.settings.gravityPower = x.gravity; }
    if (sp.center != null) joint.center = objs[sp.center];
    mgr.addJoint(joint);
  }
});
root.updateMatrixWorld(true);
mgr.setInitState();
const hum = Object.fromEntries(Object.entries(model.extensions.VRMC_vrm?.humanoid?.humanBones ?? {}).map(([k, v]) => [k, v.node]));
const motion = job.motion.map((e) => ({ idx: model.nodes.findIndex((n) => n.name === e.bone) >= 0 ? model.nodes.findIndex((n) => n.name === e.bone) : hum[e.bone], axis: e.axis, keys: e.keys }));
const at = (keys, t) => { if (t <= keys[0][0]) return keys[0][1]; for (let i = 0; i + 1 < keys.length; i++) if (t <= keys[i + 1][0]) { const u = (t - keys[i][0]) / (keys[i + 1][0] - keys[i][0]); return keys[i][1] + (keys[i + 1][1] - keys[i][1]) * u; } return keys.at(-1)[1]; };
const rest = model.nodes.map((n) => new THREE.Quaternion().fromArray(n.rotation ?? [0, 0, 0, 1]));
const match = model.nodes.map((n, i) => i).filter((i) => model.nodes[i].name.includes(job.match) || false);
const recIdx = ext.springs.filter((s) => model.nodes[s.joints[0].node].name.includes(job.match)).flatMap((s) => s.joints.map((j) => j.node));
const frames = [];
const rec = (k) => { const ps = recIdx.map((i) => { const p = new THREE.Vector3().setFromMatrixPosition(objs[i].matrixWorld); return [p.x, p.y, p.z].map((v) => Math.round(v * 1e5) / 1e5); }); frames.push({ step: k, positions: ps }); };
rec(0);
for (let k = 1; k <= job.steps; k++) {
  const t = k * job.dt;
  for (const e of motion) objs[e.idx].quaternion.copy(rest[e.idx]);
  for (const e of motion) { const ax = new THREE.Vector3(); ax[e.axis] = 1; objs[e.idx].quaternion.multiply(new THREE.Quaternion().setFromAxisAngle(ax, at(e.keys, t))); objs[e.idx].updateMatrix(); }
  root.updateMatrixWorld(true);
  mgr.update(job.dt);
  if (k % (job.record_every ?? 1) === 0) rec(k);
}
fs.writeFileSync(outP, JSON.stringify({ generated_with: '@pixiv/three-vrm-springbone 3.6.0 / three 0.170.0', joints: recIdx, frames }));
