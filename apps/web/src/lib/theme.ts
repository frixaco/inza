// Light or dark (design system: `data-theme` on <html>). Same storage key as
// the design system page.

export type Theme = 'light' | 'dark'
const KEY = 'inza-theme'

export function getTheme(): Theme {
  return (localStorage.getItem(KEY) as Theme | null) ?? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light')
}

export function setTheme(t: Theme) {
  localStorage.setItem(KEY, t)
  document.documentElement.dataset.theme = t
  window.dispatchEvent(new Event('inza-theme'))
}

/** Runs before first paint (inlined in the shell) so the theme never flashes. */
export const themeBootScript = `try{var t=localStorage.getItem('${KEY}')||(matchMedia('(prefers-color-scheme: dark)').matches?'dark':'light');document.documentElement.dataset.theme=t}catch(e){}`
