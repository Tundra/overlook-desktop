import { setTheme } from '@tauri-apps/api/app';

export type ThemePreference = 'system' | 'light' | 'dark';

/** Also read by public/theme.js, which runs before the first paint. */
const STORAGE_KEY = 'theme';

export function isThemePreference(value: unknown): value is ThemePreference {
  return value === 'system' || value === 'light' || value === 'dark';
}

export function loadThemePreference(): ThemePreference {
  const stored = localStorage.getItem(STORAGE_KEY);
  return isThemePreference(stored) ? stored : 'system';
}

export function saveThemePreference(preference: ThemePreference): void {
  localStorage.setItem(STORAGE_KEY, preference);
}

/** Applies the preference and, for `system`, keeps following the OS until cleaned up. */
export function followTheme(preference: ThemePreference): () => void {
  // Native menus and dialogs follow the app theme, not the page's.
  void setTheme(preference === 'system' ? null : preference);

  const query = window.matchMedia('(prefers-color-scheme: dark)');
  const apply = () => {
    const system = query.matches ? 'dark' : 'light';
    document.documentElement.dataset.theme = preference === 'system' ? system : preference;
  };

  apply();
  if (preference !== 'system') return () => {};
  query.addEventListener('change', apply);
  return () => query.removeEventListener('change', apply);
}
