import { openOverlay, shared, setShared } from "herdr";

const STORAGE_KEY = "project-window-size";
const SHARED_KEY = "vega.project-window-size";
const PRESETS = [
  { label: "Normal", width: 640, height: 0.7 },
  { label: "Wide", width: 0.6, height: 0.8 },
  { label: "Near full", width: 0.9, height: 0.9 },
];

function savedSize() {
  // Mirror the shared preference into each opener's separate storage.
  const size = shared(SHARED_KEY);
  try {
    const stored = localStorage.getItem(STORAGE_KEY);
    if (size != null && stored !== size) localStorage.setItem(STORAGE_KEY, size);
    return size ?? stored;
  } catch (_) { return size; }
}

export function openProjectWindow(project, size = savedSize()) {
  const { label, width, height } = PRESETS.find(preset => preset.label === size) ?? PRESETS[0];
  openOverlay({
    mod: "vega-sidebar", kind: "window",
    key: project.follow ? "vega-project-follow" : `vega-project-${project.projectConfig}`,
    width, height, props: { ...project, projectWindowSize: label },
  });
}

export function projectWindowStep(size) {
  const i = PRESETS.findIndex(preset => preset.label === size);
  return i < 0 ? 0 : i;
}

export function projectWindowSizes() { return PRESETS.map(preset => preset.label); }

// Grow (+1) or shrink (-1) one preset; stops at the ends.
export function resizeProjectWindow(project, delta) {
  const current = projectWindowStep(project.projectWindowSize);
  const next = PRESETS[Math.max(0, Math.min(PRESETS.length - 1, current + delta))].label;
  if (next === PRESETS[current].label) return;
  try { localStorage.setItem(STORAGE_KEY, next); } catch (_) {}
  setShared(SHARED_KEY, next);
  openProjectWindow(project, next);
}
