import { lazy, StrictMode, Suspense } from 'react';
import { createRoot } from 'react-dom/client';
import { Workspace } from './Workspace';
import './workspace.css';
import { isTauri } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import { ModalPage } from './ModalPage';

const IpadWorkspace = lazy(() => import('./IpadWorkspace'));
const route = new URLSearchParams(location.search);
const ipad = isTauri() && route.get('platform') === 'ios';
const modal = isTauri() && getCurrentWebviewWindow().label.startsWith('modal-');
createRoot(document.getElementById('root')!).render(
  <StrictMode>
    {ipad ? <Suspense fallback={null}><IpadWorkspace /></Suspense> : modal ? <ModalPage /> : <Workspace />}
  </StrictMode>,
);
