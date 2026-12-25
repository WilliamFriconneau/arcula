// Visionneuse STL de la page d'un fichier : WebGL seul, un seul fichier chargé, rien d'extérieur.
(() => {
  const root = document.querySelector("[data-stl]");
  if (!root) return;
  const canvas = root.querySelector("canvas");
  const tools = root.querySelector(".fx-tools");
  const progress = root.querySelector("progress");
  const amount = root.querySelector(".fx-amount");
  const state = (name) => {
    for (const panel of root.querySelectorAll("[data-state]")) panel.hidden = panel.dataset.state !== name;
    canvas.hidden = name !== "shown";
    tools.hidden = name !== "shown";
  };

  // Les octets du fichier en positions et normales, ou une erreur s'il est illisible.
  const parse = (buffer) => {
    const view = new DataView(buffer);
    const count = buffer.byteLength >= 84 ? view.getUint32(80, true) : 0;
    let points;
    if (count > 0 && buffer.byteLength === 84 + count * 50) {
      points = new Float32Array(count * 9);
      for (let triangle = 0; triangle < count; triangle++)
        for (let k = 0; k < 9; k++) points[triangle * 9 + k] = view.getFloat32(84 + triangle * 50 + 12 + k * 4, true);
    } else {
      const text = new TextDecoder().decode(buffer);
      if (!/^\s*solid/.test(text) || !/endsolid/.test(text)) throw new Error("not an STL file");
      const values = [];
      for (const found of text.matchAll(/vertex\s+(\S+)\s+(\S+)\s+(\S+)/g)) values.push(+found[1], +found[2], +found[3]);
      points = Float32Array.from(values);
    }
    if (!points.length || points.length % 9) throw new Error("no complete triangle");
    const low = [Infinity, Infinity, Infinity];
    const high = [-Infinity, -Infinity, -Infinity];
    for (let i = 0; i < points.length; i++) {
      const value = points[i];
      if (!Number.isFinite(value)) throw new Error("bad number");
      if (value < low[i % 3]) low[i % 3] = value;
      if (value > high[i % 3]) high[i % 3] = value;
    }
    // Pièce centrée, ramenée dans une sphère de rayon 1.
    const middle = low.map((value, axis) => (value + high[axis]) / 2);
    const radius = Math.hypot(high[0] - low[0], high[1] - low[1], high[2] - low[2]) / 2;
    if (!(radius > 0)) throw new Error("flat point");
    for (let i = 0; i < points.length; i++) points[i] = (points[i] - middle[i % 3]) / radius;
    const normals = new Float32Array(points.length);
    for (let i = 0; i < points.length; i += 9) {
      const ux = points[i + 3] - points[i], uy = points[i + 4] - points[i + 1], uz = points[i + 5] - points[i + 2];
      const vx = points[i + 6] - points[i], vy = points[i + 7] - points[i + 1], vz = points[i + 8] - points[i + 2];
      const x = uy * vz - uz * vy, y = uz * vx - ux * vz, z = ux * vy - uy * vx;
      const length = Math.hypot(x, y, z) || 1;
      for (let corner = 0; corner < 9; corner += 3) normals.set([x / length, y / length, z / length], i + corner);
    }
    return { points, normals };
  };

  const show = (mesh) => {
    const gl = canvas.getContext("webgl", { antialias: true });
    if (!gl) return state("webgl");
    const shader = (kind, source) => {
      const made = gl.createShader(kind);
      gl.shaderSource(made, source);
      gl.compileShader(made);
      return made;
    };
    let turn, lean, zoom, uniform;
    const home = () => { turn = -0.65; lean = 0.5; zoom = 1; };
    // L'axe Z du fichier est vertical à l'écran, comme sur un plateau d'impression.
    const setup = () => {
      const program = gl.createProgram();
      gl.attachShader(program, shader(gl.VERTEX_SHADER, `
        attribute vec3 point; attribute vec3 normal; uniform float turn, lean, zoom; uniform vec2 fit; varying vec3 facing;
        vec3 place(vec3 v) {
          float c = cos(turn), s = sin(turn), x = v.x * c - v.y * s, y = v.x * s + v.y * c;
          float cl = cos(lean), sl = sin(lean);
          return vec3(x, v.z * cl + y * sl, v.z * sl - y * cl);
        }
        void main() { vec3 p = place(point); facing = place(normal); gl_Position = vec4(p.xy * fit * zoom, -p.z * 0.5, 1.0); }`));
      gl.attachShader(program, shader(gl.FRAGMENT_SHADER, `
        precision mediump float; uniform vec3 color; varying vec3 facing;
        void main() { float light = 0.5 + 0.5 * abs(dot(normalize(facing), normalize(vec3(-0.35, 0.55, 0.76)))); gl_FragColor = vec4(color * light, 1.0); }`));
      gl.linkProgram(program);
      if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return false;
      gl.useProgram(program);
      for (const [name, data] of [["point", mesh.points], ["normal", mesh.normals]]) {
        gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
        gl.bufferData(gl.ARRAY_BUFFER, data, gl.STATIC_DRAW);
        const slot = gl.getAttribLocation(program, name);
        gl.enableVertexAttribArray(slot);
        gl.vertexAttribPointer(slot, 3, gl.FLOAT, false, 0, 0);
      }
      uniform = Object.fromEntries(["turn", "lean", "zoom", "fit", "color"].map((name) => [name, gl.getUniformLocation(program, name)]));
      gl.enable(gl.DEPTH_TEST);
      return true;
    };
    const draw = () => {
      const scale = window.devicePixelRatio || 1;
      const width = Math.round(canvas.clientWidth * scale), height = Math.round(canvas.clientHeight * scale);
      if (!width || !height) return;
      if (canvas.width !== width || canvas.height !== height) { canvas.width = width; canvas.height = height; }
      gl.viewport(0, 0, width, height);
      const side = Math.min(width, height) * 0.92;
      const hex = getComputedStyle(root).getPropertyValue("--part").trim();
      gl.uniform3fv(uniform.color, [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16) / 255));
      gl.uniform2f(uniform.fit, side / width, side / height);
      gl.uniform1f(uniform.turn, turn);
      gl.uniform1f(uniform.lean, lean);
      gl.uniform1f(uniform.zoom, zoom);
      gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
      gl.drawArrays(gl.TRIANGLES, 0, mesh.points.length / 3);
    };
    const move = (byTurn, byLean, factor) => {
      turn += byTurn;
      lean = Math.max(-1.55, Math.min(1.55, lean + byLean));
      zoom = Math.max(0.3, Math.min(8, zoom * factor));
      draw();
    };

    home();
    if (!setup()) return state("webgl");
    state("shown");
    draw();

    const fingers = new Map();
    const spread = () => {
      const [a, b] = [...fingers.values()];
      return Math.hypot(a.x - b.x, a.y - b.y);
    };
    canvas.addEventListener("pointerdown", (event) => {
      canvas.setPointerCapture(event.pointerId);
      fingers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    });
    canvas.addEventListener("pointermove", (event) => {
      const before = fingers.get(event.pointerId);
      if (!before) return;
      const apart = fingers.size === 2 ? spread() : 0;
      fingers.set(event.pointerId, { x: event.clientX, y: event.clientY });
      if (fingers.size === 1) move((event.clientX - before.x) / 120, (event.clientY - before.y) / 120, 1);
      else if (apart > 0) move(0, 0, spread() / apart);
    });
    for (const end of ["pointerup", "pointercancel"]) canvas.addEventListener(end, (event) => fingers.delete(event.pointerId));
    canvas.addEventListener("wheel", (event) => {
      event.preventDefault();
      move(0, 0, event.deltaY < 0 ? 1.1 : 1 / 1.1);
    }, { passive: false });
    const actions = {
      ArrowLeft: () => move(-0.2, 0, 1), ArrowRight: () => move(0.2, 0, 1),
      ArrowUp: () => move(0, -0.2, 1), ArrowDown: () => move(0, 0.2, 1),
      "+": () => move(0, 0, 1.25), "-": () => move(0, 0, 0.8),
      reset: () => { home(); draw(); },
    };
    // Plein écran par la mise en page : marche aussi là où le navigateur n'a pas de mode plein écran (iPhone).
    const full = tools.querySelector("[data-full]");
    const enlarge = (on) => {
      root.parentElement.classList.toggle("fx-full", on);
      document.documentElement.style.overflow = on ? "hidden" : "";
      full.textContent = on ? full.dataset.leave : full.dataset.full;
    };
    full.addEventListener("click", () => enlarge(!root.parentElement.classList.contains("fx-full")));
    document.addEventListener("keydown", (event) => { if (event.key === "Escape") enlarge(false); });
    canvas.addEventListener("keydown", (event) => {
      const action = actions[event.key];
      if (action) { event.preventDefault(); action(); }
    });
    for (const button of tools.querySelectorAll("[data-act]")) button.addEventListener("click", () => actions[button.dataset.act]());
    new ResizeObserver(draw).observe(canvas);
    matchMedia("(prefers-color-scheme: dark)").addEventListener("change", draw);
    canvas.addEventListener("webglcontextlost", (event) => event.preventDefault());
    canvas.addEventListener("webglcontextrestored", () => { if (setup()) draw(); });
  };

  const load = async () => {
    state("loading");
    let buffer;
    try {
      const answer = await fetch(root.dataset.stl);
      if (!answer.ok || !answer.body) throw new Error(String(answer.status));
      const total = +root.dataset.size;
      const bytes = new Uint8Array(total);
      const reader = answer.body.getReader();
      let got = 0;
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        bytes.set(value, got);
        got += value.length;
        progress.value = got / total;
        amount.textContent = Math.round((100 * got) / total) + " %";
      }
      if (got !== total) throw new Error("incomplete download");
      buffer = bytes.buffer;
    } catch {
      return state("network");
    }
    try {
      show(parse(buffer));
    } catch {
      state("unreadable");
    }
  };

  root.querySelector("[data-anyway]").addEventListener("click", load);
  root.querySelector("[data-again]").addEventListener("click", load);
  if (+root.dataset.size > 30e6) state("large");
  else load();
})();
