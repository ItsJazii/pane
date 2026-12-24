// Bound the backing store even on high-DPI monitors. Only the soft snow
// overlay is scaled; Pane's text and meters stay at native resolution.
const WIDTH = 380;
const HEIGHT = 566;
const IDLE_MS = 45_000;

function snowSprite(light: boolean): HTMLCanvasElement {
  const sprite = document.createElement("canvas");
  sprite.width = sprite.height = 24;
  const brush = sprite.getContext("2d")!;
  // Bake a soft offset shadow into the light sprite once, not per flake.
  if (light) {
    const shadow = brush.createRadialGradient(12, 14, 0, 12, 14, 11);
    shadow.addColorStop(0, "#476889cd");
    shadow.addColorStop(1, "#47688900");
    brush.fillStyle = shadow;
    brush.fillRect(0, 0, 24, 24);
  }
  const gradient = brush.createRadialGradient(12, 11, 0, 12, 11, light ? 8 : 12);
  gradient.addColorStop(0, "white");
  gradient.addColorStop(.42, "#eef8ffc0");
  gradient.addColorStop(.7, "#eef8ff54");
  gradient.addColorStop(1, "#eef8ff00");
  brush.fillStyle = gradient;
  brush.fillRect(0, 0, 24, 24);
  return sprite;
}

export function startSnowfall(): () => void {
  const canvas = document.createElement("canvas");
  canvas.id = "snowfall-layer";
  canvas.setAttribute("aria-hidden", "true");
  canvas.width = WIDTH;
  canvas.height = HEIGHT;
  const ctx = canvas.getContext("2d");
  if (!ctx) return () => {};
  const dark = snowSprite(false);
  const light = snowSprite(true);
  const flakes = Array.from({ length: 580 }, () => {
    const depth = Math.random() ** 1.6;
    return {
      x: Math.random() * WIDTH,
      y: Math.random() * HEIGHT,
      phase: Math.random() * 2 * Math.PI,
      speed: 14 + depth * (46 + 36 * Math.random()),
      size: 1.4 + 2.7 * depth + 6 * depth ** 6,
      opacity: .5 + Math.random() * .5,
    };
  });

  let timer: number | undefined;
  let lastActivity = 0;
  let previous = 0;
  let elapsed = 0;
  const stop = () => {
    window.clearInterval(timer);
    timer = undefined;
    ctx.clearRect(0, 0, WIDTH, HEIGHT);
  };
  const draw = () => {
    const now = performance.now();
    const remaining = IDLE_MS - (now - lastActivity);
    if (remaining <= 0) return stop();
    const dt = Math.min(.1, (now - previous) / 1000);
    previous = now;
    elapsed += dt;
    const daylight = document.documentElement.dataset.theme === "light";
    const sprite = daylight ? light : dark;
    // A short denser bank every 21 seconds, easing in and out over 3 s.
    const flurry = Math.max(0, Math.min(1, (5 - Math.abs(elapsed % 21 - 10)) / 3));
    const wind = 7 + 12 * Math.sin(.91 * elapsed) + 6 * flurry;
    const fade = Math.min(1, remaining / 2000);
    ctx.clearRect(0, 0, WIDTH, HEIGHT);
    for (let i = 0; i < flakes.length; i++) {
      const f = flakes[i];
      const strength = i < 320 ? 1 : flurry;
      if (!strength) break;
      f.x = (f.x + dt * (wind + 9 * Math.sin(elapsed * 1.5 + f.phase)) + WIDTH) % WIDTH;
      f.y = (f.y + dt * f.speed) % HEIGHT;
      // Let the edges catch more light than the text and meter surfaces.
      const edge = 1 - Math.min(f.x, WIDTH - f.x, f.y) / 38;
      ctx.globalAlpha = fade * strength * f.opacity * Math.max(daylight ? .22 : .33, edge);
      ctx.drawImage(sprite, f.x, f.y, f.size, f.size);
    }
  };

  // A compositor animation runs at the monitor's full refresh rate even
  // when the flakes barely move. Limit paints and sleep after inactivity.
  const wake = () => {
    lastActivity = performance.now();
    if (timer !== undefined) return;
    previous = lastActivity;
    timer = window.setInterval(draw, 1000 / 24);
  };
  const events = ["pointerdown", "pointermove", "wheel", "keydown"];
  const pause = () => {
    for (const event of events) window.removeEventListener(event, wake);
    stop();
  };
  const observer = new IntersectionObserver(([entry]) => {
    if (!canvas.isConnected || !entry.isIntersecting) return pause();
    for (const event of events) window.addEventListener(event, wake, { passive: true });
    wake();
  });
  document.body.appendChild(canvas);
  observer.observe(canvas);
  return () => {
    observer.disconnect();
    pause();
    canvas.remove();
  };
}
