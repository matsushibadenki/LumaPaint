// Generate Tauri's local Xcode project, then link the iOS SDK zlib used by libpng.
import { spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const project = fileURLToPath(new URL('../src-tauri/gen/apple/', import.meta.url));

function run(command, args, cwd) {
  const result = spawnSync(command, args, { cwd, stdio: 'inherit' });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}

run('npm', ['run', 'tauri', '--', 'ios', 'init', '--ci', '--skip-targets-install'], root);
const specPath = project + 'project.yml';
const spec = readFileSync(specPath, 'utf8');
const library = '      - sdk: libz.tbd';
if (!spec.includes(library)) {
  const anchor = '      - sdk: Metal.framework';
  if (!spec.includes(anchor)) throw new Error('The generated iOS target has no Metal dependency');
  writeFileSync(specPath, spec.replace(anchor, `${anchor}\n${library}`));
}
run('xcodegen', ['generate'], project);
