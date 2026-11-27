import * as linux from './linux.js';
import * as darwin from './darwin.js';
import * as win32 from './win32.js';

/**
 * Platforma özgü işler tek bir arayüzün arkasında:
 *   readSelection(), notify(title, body), copyToClipboard(text), popupCandidates({ appDir, repoRoot })
 * Windows/macOS sürümleri ayrı dosyalarda; ileride kendi depolarına ayrılabilir.
 */
const impls = { linux, darwin, win32 };

export const platform = impls[process.platform] || linux;
