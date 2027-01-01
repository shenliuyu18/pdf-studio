// Pure-JS SVG transform & path -> PDF vector content operators (no external runtime deps).

export function multiplyMatrix(m, n) {
  return [
    m[0] * n[0] + m[2] * n[1],
    m[1] * n[0] + m[3] * n[1],
    m[0] * n[2] + m[2] * n[3],
    m[1] * n[2] + m[3] * n[3],
    m[0] * n[4] + m[2] * n[5] + m[4],
    m[1] * n[4] + m[3] * n[5] + m[5],
  ];
}

export function parseTransform(str) {
  let acc = [1, 0, 0, 1, 0, 0];
  if (!str) return acc;
  const re = /([a-zA-Z]+)\s*\(([^)]*)\)/g;
  let m;
  while ((m = re.exec(str)) !== null) {
    const kind = m[1].toLowerCase();
    const nums = (m[2].match(/[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?/g) || []).map(Number);
    let t = [1, 0, 0, 1, 0, 0];
    if (kind === "matrix" && nums.length >= 6) t = nums.slice(0, 6);
    else if (kind === "translate") t = [1, 0, 0, 1, nums[0] || 0, nums[1] || 0];
    else if (kind === "scale") t = [nums[0] ?? 1, 0, 0, nums.length > 1 ? nums[1] : (nums[0] ?? 1), 0, 0];
    else if (kind === "skewx") t = [1, 0, Math.tan(((nums[0] || 0) * Math.PI) / 180), 1, 0, 0];
    else if (kind === "skewy") t = [1, Math.tan(((nums[0] || 0) * Math.PI) / 180), 0, 1, 0, 0];
    else if (kind === "rotate" && nums.length) {
      const rad = (nums[0] * Math.PI) / 180;
      const cos = Math.cos(rad), sin = Math.sin(rad);
      const rot = [cos, sin, -sin, cos, 0, 0];
      if (nums.length >= 3) {
        const [cx, cy] = nums;
        t = multiplyMatrix(multiplyMatrix([1, 0, 0, 1, cx, cy], rot), [1, 0, 0, 1, -cx, -cy]);
      } else t = rot;
    }
    if (t.every((n) => Number.isFinite(n))) acc = multiplyMatrix(acc, t);
  }
  return acc;
}

function applyPt(m, x, y) {
  return [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]];
}

function fmt(n) {
  const v = Math.abs(n) < 1e-6 ? 0 : n;
  return v.toFixed(3).replace(/\.?0+$/, "") || "0";
}

function arcToCubics(x1, y1, rx, ry, phiDeg, largeArc, sweep, x2, y2) {
  if (x1 === x2 && y1 === y2) return [];
  if (rx === 0 || ry === 0) return [{ type: "L", pts: [x2, y2] }];
  rx = Math.abs(rx); ry = Math.abs(ry);
  const phi = (phiDeg * Math.PI) / 180;
  const cp = Math.cos(phi), sp = Math.sin(phi);
  const dx = (x1 - x2) / 2, dy = (y1 - y2) / 2;
  const x1p = cp * dx + sp * dy, y1p = -sp * dx + cp * dy;
  const lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
  if (lam > 1) {
    const s = Math.sqrt(lam);
    rx *= s; ry *= s;
  }
  const num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
  const den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
  const sign = (largeArc === sweep) ? -1 : 1;
  if (den <= 1e-12) return [{ type: "L", pts: [x2, y2] }];
  const co = sign * Math.sqrt(Math.max(0, num / den));
  const cxp = (co * rx * y1p) / ry;
  const cyp = (-co * ry * x1p) / rx;
  const cx = cp * cxp - sp * cyp + (x1 + x2) / 2;
  const cy = sp * cxp + cp * cyp + (y1 + y2) / 2;
  const angle = (ux, uy, vx, vy) => {
    const dot = ux * vx + uy * vy;
    const len = Math.hypot(ux, uy) * Math.hypot(vx, vy) || 1;
    let a = Math.acos(Math.max(-1, Math.min(1, dot / len)));
    if (ux * vy - uy * vx < 0) a = -a;
    return a;
  };
  let theta1 = angle(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry);
  let dtheta = angle((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
  if (!sweep && dtheta > 0) dtheta -= 2 * Math.PI;
  if (sweep && dtheta < 0) dtheta += 2 * Math.PI;

  const segs = [];
  const nSeg = Math.max(1, Math.ceil(Math.abs(dtheta) / (Math.PI / 2)));
  const delta = dtheta / nSeg;
  const ptAt = (t) => [
    cx + rx * Math.cos(t) * cp - ry * Math.sin(t) * sp,
    cy + rx * Math.cos(t) * sp + ry * Math.sin(t) * cp,
  ];
  const derivAt = (t) => [
    -rx * Math.sin(t) * cp - ry * Math.cos(t) * sp,
    -rx * Math.sin(t) * sp + ry * Math.cos(t) * cp,
  ];
  for (let i = 0; i < nSeg; i++) {
    const t1 = theta1, t2 = theta1 + delta;
    theta1 = t2;
    const alpha = (4 / 3) * Math.tan((t2 - t1) / 4);
    const [sx0, sy0] = ptAt(t1);
    const [ex0, ey0] = ptAt(t2);
    const [d1x, d1y] = derivAt(t1);
    const [d2x, d2y] = derivAt(t2);
    segs.push({ pts: [sx0 + alpha * d1x, sy0 + alpha * d1y, ex0 - alpha * d2x, ey0 - alpha * d2y, ex0, ey0] });
  }
  return segs;
}

export function svgPathToPdfOps(d, matrix = [1, 0, 0, 1, 0, 0], evenOdd = false) {
  const tokens = String(d || "").match(/[A-Za-z]|[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?/g) || [];
  let ti = 0;
  let cmd = null;
  let cx = 0, cy = 0, sx = 0, sy = 0;
  let lastCubicCtrl = null, lastQuadCtrl = null, prevCmd = "";
  const ops = [];

  const readFlag = () => {
    if (ti >= tokens.length) throw new Error("SVG arc flag 缺失");
    const tok = tokens[ti];
    if (/^[01]{2,}$/.test(tok)) { tokens[ti] = tok.slice(1); return Number(tok[0]); }
    ti++;
    if (tok === "0" || tok === "1") return Number(tok);
    throw new Error("SVG arc flag 非法: " + tok);
  };
  const readNums = (n) => {
    const out = [];
    for (let k = 0; k < n; k++) {
      if (ti >= tokens.length || /^[A-Za-z]$/.test(tokens[ti])) throw new Error(`SVG path 参数不足于指令 ${cmd}`);
      const v = Number(tokens[ti++]);
      if (!Number.isFinite(v)) throw new Error("SVG path 含非法数值");
      out.push(v);
    }
    return out;
  };
  const emitM = (x, y) => { const [px, py] = applyPt(matrix, x, y); ops.push(`${fmt(px)} ${fmt(py)} m`); };
  const emitL = (x, y) => { const [px, py] = applyPt(matrix, x, y); ops.push(`${fmt(px)} ${fmt(py)} l`); };
  const emitC = (x1, y1, x2, y2, x3, y3) => {
    const a = applyPt(matrix, x1, y1), b = applyPt(matrix, x2, y2), c = applyPt(matrix, x3, y3);
    ops.push(`${fmt(a[0])} ${fmt(a[1])} ${fmt(b[0])} ${fmt(b[1])} ${fmt(c[0])} ${fmt(c[1])} c`);
  };

  while (ti < tokens.length) {
    if (/^[A-Za-z]$/.test(tokens[ti])) {
      cmd = tokens[ti++];
    } else if (!cmd) {
      break;
    }
    const rel = cmd === cmd.toLowerCase();
    const up = cmd.toUpperCase();
    if (up === "Z") {
      ops.push("h");
      cx = sx; cy = sy;
      cmd = null;
      prevCmd = "Z";
      continue;
    }
    if (up === "M") {
      const [x, y] = readNums(2);
      cx = rel ? cx + x : x; cy = rel ? cy + y : y;
      sx = cx; sy = cy;
      emitM(cx, cy);
      prevCmd = "M";
      cmd = rel ? "l" : "L"; // subsequent coordinate pairs are implicit lineto
      lastCubicCtrl = lastQuadCtrl = null;
      continue;
    }
    if (up === "L") {
      const [x, y] = readNums(2);
      cx = rel ? cx + x : x; cy = rel ? cy + y : y;
      emitL(cx, cy); lastCubicCtrl = lastQuadCtrl = null;
    } else if (up === "H") {
      const [x] = readNums(1);
      cx = rel ? cx + x : x;
      emitL(cx, cy); lastCubicCtrl = lastQuadCtrl = null;
    } else if (up === "V") {
      const [y] = readNums(1);
      cy = rel ? cy + y : y;
      emitL(cx, cy); lastCubicCtrl = lastQuadCtrl = null;
    } else if (up === "C") {
      const [x1, y1, x2, y2, x, y] = readNums(6);
      if (rel) { emitC(cx + x1, cy + y1, cx + x2, cy + y2, cx + x, cy + y); lastCubicCtrl = [cx + x2, cy + y2]; cx += x; cy += y; }
      else { emitC(x1, y1, x2, y2, x, y); lastCubicCtrl = [x2, y2]; cx = x; cy = y; }
      lastQuadCtrl = null;
    } else if (up === "S") {
      const [x2, y2, x, y] = readNums(4);
      const usePrev = prevCmd === "C" || prevCmd === "S";
      const c1x = usePrev && lastCubicCtrl ? 2 * cx - lastCubicCtrl[0] : cx;
      const c1y = usePrev && lastCubicCtrl ? 2 * cy - lastCubicCtrl[1] : cy;
      const ax1 = c1x, ay1 = c1y, ax2 = rel ? cx + x2 : x2, ay2 = rel ? cy + y2 : y2, ax = rel ? cx + x : x, ay = rel ? cy + y : y;
      emitC(ax1, ay1, ax2, ay2, ax, ay);
      lastCubicCtrl = [ax2, ay2]; lastQuadCtrl = null;
      cx = ax; cy = ay;
    } else if (up === "Q" || up === "T") {
      let qx, qy, ex, ey;
      if (up === "Q") {
        const [qx0, qy0, x0, y0] = readNums(4);
        qx = rel ? cx + qx0 : qx0; qy = rel ? cy + qy0 : qy0;
        ex = rel ? cx + x0 : x0; ey = rel ? cy + y0 : y0;
      } else {
        const [x0, y0] = readNums(2);
        const usePrev = prevCmd === "Q" || prevCmd === "T";
        qx = usePrev && lastQuadCtrl ? 2 * cx - lastQuadCtrl[0] : cx;
        qy = usePrev && lastQuadCtrl ? 2 * cy - lastQuadCtrl[1] : cy;
        ex = rel ? cx + x0 : x0; ey = rel ? cy + y0 : y0;
      }
      const c1x = cx + (2 / 3) * (qx - cx), c1y = cy + (2 / 3) * (qy - cy);
      const c2x = ex + (2 / 3) * (qx - ex), c2y = ey + (2 / 3) * (qy - ey);
      emitC(c1x, c1y, c2x, c2y, ex, ey);
      lastQuadCtrl = [qx, qy]; lastCubicCtrl = null;
      cx = ex; cy = ey;
      prevCmd = up;
      continue;
    } else if (up === "A") {
      const [rx, ry, phi] = readNums(3);
      const laf = readFlag(), swf = readFlag();
      const [x0, y0] = readNums(2);
      const ex = rel ? cx + x0 : x0, ey = rel ? cy + y0 : y0;
      const cubics = arcToCubics(cx, cy, rx, ry, phi, laf ? 1 : 0, swf ? 1 : 0, ex, ey);
      for (const s of cubics) {
        if (s.type === "L") emitL(s.pts[0], s.pts[1]);
        else emitC(s.pts[0], s.pts[1], s.pts[2], s.pts[3], s.pts[4], s.pts[5]);
      }
      cx = ex; cy = ey; lastCubicCtrl = lastQuadCtrl = null;
    } else {
      throw new Error(`不支持的 SVG 路径指令 ${cmd}`);
    }
    prevCmd = up === "S" ? "S" : up === "C" ? "C" : up;
  }
  if (ops.length) ops.push(evenOdd ? "f*" : "f");
  return ops.join("\n");
}

export function svgNodeToPdfContents(svgNode, targetW, targetH) {
  const vbAttr = svgNode.getAttribute("viewBox");
  let vx = 0, vy = 0, vw = 0, vh = 0;
  if (vbAttr) {
    const p = vbAttr.split(/[\s,]+/).map(Number);
    if (p.length >= 4) [vx, vy, vw, vh] = p;
  }
  if (!vw || !vh) {
    vw = parseFloat(svgNode.getAttribute("width")) || 100;
    vh = parseFloat(svgNode.getAttribute("height")) || 40;
  }
  if (targetW <= 0 || targetH <= 0) throw new Error("公式目标尺寸必须大于 0");
  const boxM = [targetW / vw, 0, 0, -targetH / vh, -vx * (targetW / vw), (vy + vh) * (targetH / vh)];
  const out = [];

  const walk = (el, parentM) => {
    const tag = (el.tagName || "").toLowerCase();
    const localM = parseTransform(el.getAttribute("transform"));
    const fullM = multiplyMatrix(parentM, localM);
    if (tag === "path") {
      const d = el.getAttribute("d");
      if (el.getAttribute("fill") === "none") return;
      if (d) {
        const evenOdd = el.getAttribute("fill-rule") === "evenodd";
        out.push(svgPathToPdfOps(d, multiplyMatrix(boxM, fullM), evenOdd));
      }
      return;
    }
    if (tag === "rect") {
      const x = parseFloat(el.getAttribute("x")) || 0;
      const y = parseFloat(el.getAttribute("y")) || 0;
      const w = parseFloat(el.getAttribute("width")) || 0;
      const h = parseFloat(el.getAttribute("height")) || 0;
      if (w > 0 && h > 0 && el.getAttribute("fill") !== "none") {
        const m = multiplyMatrix(boxM, fullM);
        const p0 = applyPt(m, x, y), p1 = applyPt(m, x + w, y), p2 = applyPt(m, x + w, y + h), p3 = applyPt(m, x, y + h);
        out.push(`${fmt(p0[0])} ${fmt(p0[1])} m\n${fmt(p1[0])} ${fmt(p1[1])} l\n${fmt(p2[0])} ${fmt(p2[1])} l\n${fmt(p3[0])} ${fmt(p3[1])} l\nh\nf`);
      }
      return;
    }
    if (tag === "defs" || tag === "use") return; // fontCache:'none' produces no defs/use
    for (const child of Array.from(el.children || [])) walk(child, fullM);
  };
  walk(svgNode, [1, 0, 0, 1, 0, 0]);
  return out.filter((s) => s && s.length > 2);
}
