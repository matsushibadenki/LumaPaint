export type Sample = { x: number; y: number; pressure: number; tilt: [number, number] | null };

const radians = Math.PI / 180;
const upright = Math.PI / 2;

function tipTilt(event: PointerEvent): [number, number] {
  const { altitudeAngle, azimuthAngle, tiltX, tiltY } = event;
  if (Number.isFinite(altitudeAngle) && Number.isFinite(azimuthAngle) && altitudeAngle < upright) {
    const strength = 1 - Math.max(0, altitudeAngle) / upright;
    return [Math.cos(2 * azimuthAngle) * strength, Math.sin(2 * azimuthAngle) * strength];
  }
  if (!tiltX && !tiltY) return [0, 0];
  // Older WebKit reports its inclinations around the screen axes in degrees.
  const x = Math.tan(Math.max(-90, Math.min(90, tiltX || 0)) * radians);
  const y = Math.tan(Math.max(-90, Math.min(90, tiltY || 0)) * radians);
  const azimuth = Math.atan2(y, x);
  const strength = Math.atan(Math.hypot(x, y)) / upright;
  return [Math.cos(2 * azimuth) * strength, Math.sin(2 * azimuth) * strength];
}

export function pointerSample(
  event: PointerEvent, bounds: Pick<DOMRect, 'left' | 'top'>, tiltEnabled: boolean,
): Sample {
  const pen = event.pointerType === 'pen';
  return {
    x: event.clientX - bounds.left,
    y: event.clientY - bounds.top,
    pressure: pen && Number.isFinite(event.pressure) ? Math.max(0, Math.min(1, event.pressure)) : 1,
    tilt: pen ? (tiltEnabled ? tipTilt(event) : [0, 0]) : null,
  };
}

export function appendSample(samples: Sample[], next: Sample) {
  // Fall back to a coarser path if presentation falls behind, keeping samples
  // distributed over the pending interval and retaining the newest position.
  if (samples.length === 64) {
    for (let index = 1; index < 31; index++) samples[index] = samples[2 * index];
    samples[31] = samples[63];
    samples.length = 32;
  }
  samples.push(next);
}
