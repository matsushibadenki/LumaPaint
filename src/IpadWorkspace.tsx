import { invoke } from '@tauri-apps/api/core';
import { useCallback, useEffect, useRef, useState, type PointerEvent } from 'react';
import { Icon } from './components/Icon';
import { initialLocale, messages, savePreference, type Locale } from './i18n';
import { ipadMessages } from './ipad-i18n';
import './ipad.css';

type Sample = { x: number; y: number; pressure: number };
type Area = { x: number; y: number; width: number; height: number; scale: number; dark: boolean };
type Edit = { kind: 'layout'; area: Area }
  | { kind: 'begin'; sample: Sample; size: number; color: number[]; eraser: boolean }
  | { kind: 'extend'; samples: Sample[] }
  | { kind: 'finish' | 'undo' | 'redo' };
type History = { canUndo: boolean; canRedo: boolean };
type Gesture = { pointerId: number; samples: Sample[]; scheduled: boolean };

function sample(event: globalThis.PointerEvent, bounds: DOMRect): Sample {
  return {
    x: event.clientX - bounds.left,
    y: event.clientY - bounds.top,
    pressure: event.pointerType === 'pen' ? event.pressure : 1,
  };
}

export default function IpadWorkspace() {
  const [locale, setLocale] = useState(initialLocale);
  const [eraser, setEraser] = useState(false);
  const [size, setSize] = useState(16);
  const [color, setColor] = useState('#202020');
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
    if (!ready || gesture.current !== null || event.button !== 0) return;
    gesture.current = { pointerId: event.pointerId, samples: [], scheduled: false };
    event.currentTarget.setPointerCapture(event.pointerId);
    const bounds = event.currentTarget.getBoundingClientRect();
    const rgb = [1, 3, 5].map(offset => parseInt(color.slice(offset, offset + 2), 16));
    void send({ kind: 'begin', sample: sample(event.nativeEvent, bounds), size, color: rgb, eraser });
  }

  function move(event: PointerEvent<HTMLDivElement>) {
    const active = gesture.current;
    if (active?.pointerId !== event.pointerId) return;
    const bounds = event.currentTarget.getBoundingClientRect();
    const events = event.nativeEvent.getCoalescedEvents?.();
    for (const input of events?.length ? events : [event.nativeEvent]) {
      const index = Math.min(active.samples.length, 63);
      active.samples[index] = sample(input, bounds);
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
    const samples = active.samples.splice(0);
    if (samples.length) void send({ kind: 'extend', samples });
    void send({ kind: 'finish' });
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
    {error && <div className="ipad-error" role="alert">
      <div>
        <strong>{labels.failed}</strong>
        <div className="ipad-error-detail">{error}</div>
      </div>
      <button type="button" onClick={layout}>{labels.retry}</button>
    </div>}
    <div ref={canvas} className="ipad-canvas" aria-label={labels.artwork}
      onPointerDown={begin} onPointerMove={move} onPointerUp={finish}
      onPointerCancel={finish} onLostPointerCapture={finish}>
      {!ready && !error && <span role="status">{labels.loading}</span>}
    </div>
  </main>;
}
