import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'

const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8')
const startupStyles = readFileSync(new URL('./startup.css', import.meta.url), 'utf8')

describe('initial startup screen', () => {
  it('matches the repository restoration screen before the React app mounts', () => {
    expect(html).toContain('<div id="startup-screen"><section class="repository-startup-loading" role="status" aria-live="polite"')
    expect(html).toContain('<div id="root" inert></div>')
    expect(html).toContain('<img class="repository-startup-mark" src="/app-icon.svg" alt="" aria-hidden="true"/>')
    expect(html).toContain('class="repository-startup-project"')
    expect(html).toContain('data-startup-repository-name')
    expect(html).toContain('data-startup-repository-path')
    expect(html).toContain('class="repository-startup-status"')
  })

  it('applies the saved theme before the first screen is painted', () => {
    expect(html.indexOf("localStorage.getItem('branchline.theme.v1')")).toBeLessThan(html.indexOf('class="repository-startup-loading"'))
    expect(html).toContain("document.documentElement.classList.toggle('theme-light', !dark)")
    expect(html).toContain('branchline.recentRepositories.v1')
    expect(html).toContain("data-startup-repository-name")
  })

  it('ships the shared startup styles as a render-blocking stylesheet', () => {
    expect(html).toContain('<link rel="stylesheet" href="./src/startup.css" />')
    expect(startupStyles).toContain('.repository-startup-loading')
    expect(startupStyles).toContain('.repository-startup-project-info')
    expect(startupStyles).toContain('.repository-startup-status')
  })

  it('fills the window without fading the startup content in', () => {
    expect(startupStyles).toMatch(/\.repository-startup-loading\s*\{[^}]*width:\s*100%[^}]*height:\s*100%/s)
    expect(startupStyles).not.toContain('animation: fadeIn')
    expect(startupStyles).toContain('#root[inert] { visibility: hidden; }')
    expect(startupStyles).toContain('#startup-screen { position: fixed; inset: 0; z-index: 1400; }')
    expect(html).toContain("if (locale === 'en-US') historyStatus.textContent = historyStatus.dataset.historyEn")
  })
})
