import { invoke } from '@tauri-apps/api/core';
import { useCallback, useEffect, useRef, useState, type PointerEvent } from 'react';
import { Icon } from './components/Icon';
import { initialLocale, messages, readPreference, savePreference, type Locale } from './i18n';
import { ipadMessages } from './ipad-i18n';
import { appendSample, pointerSample, type Sample } from './ipad-pointer';
import './ipad.css';

type Area = { x: number; y: number; width: number; height: number; scale: number; dark: boolean };
type Edit = { kind: 'layout'; area: Area }
  | { kind: 'begin'; sample: Sample; size: number; color: number[]; eraser: boolean; pressureOpacity: boolean }
  | { kind: 'extend'; samples: Sample[] }
  | { kind: 'finish' | 'cancel' | 'undo' | 'redo' };
type History = { canUndo: boolean; canRedo: boolean };
type Gesture = {
  pointerId: number; pen: boolean; tiltEnabled: boolean; last: Sample;
  samples: Sample[]; scheduled: boolean;
};

export default function IpadWorkspace() {
  const [locale, setLocale] = useState(initialLocale);
  const [eraser, setEraser] = useState(false);
  const [size, setSize] = useState(16);
  const [color, setColor] = useState('#202020');
  const [pencilOnly, setPencilOnly] = useState(() => readPreference('ipad-pencil-only') === 'true');
  const [pressureOpacity, setPressureOpacity] = useState(() => readPreference('ipad-pressure-opacity') !== 'false');
  const [tiltEnabled, setTiltEnabled] = useState(() => readPreference('ipad-tilt') !== 'false');
  const [pencilSettingsOpen, setPencilSettingsOpen] = useState(false);
  const [ready, setReady] = useState(false);
  const [error, setError] = useState('');
  const [history, setHistory] = useState<History>({ canUndo: false, canRedo: false });

  const canvas = useRef<HTMLDivElement>(null);
  const gesture = useRef<Gesture | null>(null);
  const queue = useRef(Promise.resolve());
  const labels = ipadMessages[locale];

  const send = useCallback((edit: Edit | (() => Edit | undefined)) => {
    const result = queue.current.then(async () => {
      const request = typeof edit === 'function' ? edit() : edit;
      if (!request) return;
      try {
        const next = await invoke<History>('ipad_edit', { edit: request });
        setHistory(previous => previous.canUndo === next.canUndo && previous.canRedo === next.canRedo
          ? previous : next);
        if (request.kind === 'layout') setReady(true);
        setError('');
      } catch (cause) {
        setError(String(cause));
      }
    });
    queue.current = result;
    return result;
  }, []);

  const layout = useCallback(() => {
    const bounds = canvas.current?.getBoundingClientRect();
    if (!bounds || !bounds.width || !bounds.height || document.hidden) return;
    void send({
      kind: 'layout',
      area: {
        x: bounds.left, y: bounds.top, width: bounds.width, height: bounds.height,
        scale: window.devicePixelRatio,
        dark: window.matchMedia('(prefers-color-scheme: dark)').matches,
      },
    });
  }, [send]);

  useEffect(() => {
    const element = canvas.current;
    if (!element) return;
    const observer = new ResizeObserver(layout);
    observer.observe(element);
    const appearance = window.matchMedia('(prefers-color-scheme: dark)');
    appearance.addEventListener('change', layout);
    window.addEventListener('resize', layout);
    document.addEventListener('visibilitychange', layout);
    return () => {
      observer.disconnect();
      appearance.removeEventListener('change', layout);
      window.removeEventListener('resize', layout);
      document.removeEventListener('visibilitychange', layout);
    };
  }, [layout]);

  useEffect(() => {
    document.documentElement.lang = locale;
    savePreference('locale', locale);
  }, [locale]);

  function begin(event: PointerEvent<HTMLDivElement>) {
    const pen = event.pointerType === 'pen';
    if (!ready || event.button !== 0 || (pencilOnly && !pen)) return;
    const active = gesture.current;
    if (active) {
      if (!pen || active.pen) return;
      abort(active);
    }
    event.currentTarget.setPointerCapture(event.pointerId);
    const bounds = event.currentTarget.getBoundingClientRect();
    const first = pointerSample(event.nativeEvent, bounds, tiltEnabled);
    gesture.current = {
      pointerId: event.pointerId, pen, tiltEnabled, last: first, samples: [], scheduled: false,
    };
    const rgb = [1, 3, 5].map(offset => parseInt(color.slice(offset, offset + 2), 16));
    void send({
      kind: 'begin', sample: first, size, color: rgb, eraser,
      pressureOpacity: pen && pressureOpacity,
    });
  }

  function move(event: PointerEvent<HTMLDivElement>) {
    const active = gesture.current;
    if (active?.pointerId !== event.pointerId) return;
    const bounds = event.currentTarget.getBoundingClientRect();
    const events = event.nativeEvent.getCoalescedEvents?.();
    for (const input of events?.length ? events : [event.nativeEvent]) {
      active.last = pointerSample(input, bounds, active.tiltEnabled);
      appendSample(active.samples, active.last);
    }
    if (active.scheduled) return;
    active.scheduled = true;
    void send(() => {
      active.scheduled = false;
      const samples = active.samples.splice(0);
      return samples.length ? { kind: 'extend', samples } : undefined;
    });
  }

  function finish(event: PointerEvent<HTMLDivElement>) {
    const active = gesture.current;
    if (active?.pointerId !== event.pointerId) return;
    gesture.current = null;
    const { left, top } = event.currentTarget.getBoundingClientRect();
    const x = event.clientX - left;
    const y = event.clientY - top;
    // Pointer release reports zero pressure. Only use its final coordinate.
    if (x !== active.last.x || y !== active.last.y) appendSample(active.samples, { ...active.last, x, y });
    const samples = active.samples.splice(0);
    if (samples.length) void send({ kind: 'extend', samples });
    void send({ kind: 'finish' });
  }

  function abort(active: Gesture) {
    gesture.current = null;
    active.samples.length = 0;
    void send({ kind: 'cancel' });
  }

  function cancel(event: PointerEvent<HTMLDivElement>) {
    const active = gesture.current;
    if (active?.pointerId === event.pointerId) abort(active);
  }

  function updateOption(key: string, value: boolean, set: (value: boolean) => void) {
    set(value);
    savePreference(key, String(value));
  }

  return <main className="ipad-workspace">
    <header className="ipad-tools" aria-label={labels.toolbar}>
      <div className="ipad-tool-group">
        <button type="button" title={labels.brush} aria-label={labels.brush} aria-pressed={!eraser}
          onClick={() => setEraser(false)}><Icon name="brush" /></button>
        <button type="button" title={labels.eraser} aria-label={labels.eraser} aria-pressed={eraser}
          onClick={() => setEraser(true)}><Icon name="eraser" /></button>
        <input type="color" value={color} aria-label={labels.color}
          onChange={event => setColor(event.currentTarget.value)} />
        <button type="button" title={labels.pencilSettings} aria-label={labels.pencilSettings}
          aria-controls="ipad-pencil-options" aria-expanded={pencilSettingsOpen}
          onClick={() => setPencilSettingsOpen(value => !value)}><Icon name="vectorPencil" /></button>
      </div>
      <label className="ipad-size">
        <span className="ipad-size-name">{labels.size}</span>
        <input type="range" min="1" max="128" value={size}
          onChange={event => setSize(event.currentTarget.valueAsNumber)} />
        <output>{size} px</output>
      </label>
      <div className="ipad-tool-group">
        <button type="button" title={labels.undo} aria-label={labels.undo} disabled={!history.canUndo}
          onClick={() => { if (gesture.current === null) void send({ kind: 'undo' }); }}><Icon name="undo" /></button>
        <button type="button" title={labels.redo} aria-label={labels.redo} disabled={!history.canRedo}
          onClick={() => { if (gesture.current === null) void send({ kind: 'redo' }); }}><Icon name="redo" /></button>
        <select value={locale} aria-label={messages[locale].language}
          onChange={event => setLocale(event.currentTarget.value as Locale)}>
          <option value="en">EN</option><option value="ja">日本語</option><option value="zh-CN">简中</option>
        </select>
      </div>
    </header>
    {pencilSettingsOpen &&
      <div id="ipad-pencil-options" className="ipad-pencil-controls" role="group" aria-label={labels.pencilSettings}>
        <label><input type="checkbox" checked={pencilOnly} onChange={event =>
          updateOption('ipad-pencil-only', event.currentTarget.checked, setPencilOnly)} />{labels.pencilOnly}</label>
        <label><input type="checkbox" checked={pressureOpacity} onChange={event =>
          updateOption('ipad-pressure-opacity', event.currentTarget.checked, setPressureOpacity)} />{labels.pressureOpacity}</label>
        <label><input type="checkbox" checked={tiltEnabled} onChange={event =>
          updateOption('ipad-tilt', event.currentTarget.checked, setTiltEnabled)} />{labels.tilt}</label>
      </div>}
    {error && <div className="ipad-error" role="alert">
      <div>
        <strong>{labels.failed}</strong>
        <div className="ipad-error-detail">{error}</div>
      </div>
      <button type="button" onClick={layout}>{labels.retry}</button>
    </div>}
    <div ref={canvas} className="ipad-canvas" aria-label={labels.artwork}
      onPointerDown={begin} onPointerMove={move} onPointerUp={finish}
      onPointerCancel={cancel} onLostPointerCapture={cancel}>
      {!ready && !error && <span role="status">{labels.loading}</span>}
    </div>
  </main>;
}
