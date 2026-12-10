import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { describe, expect, it, vi } from 'vitest';
import AppShell from '../components/AppShell';
import { LanguageProvider } from '../context/LanguageContext';
import { ThemeProvider } from '../context/ThemeContext';

vi.mock('../context/AuthContext', () => ({
  useAuth: () => ({
    user: {
      id: '1', username: 'admin', role: 'admin', quota_bytes: 0, used_bytes: 0,
      expires_at: null, enabled: true, language: 'en', telegram_id: null,
    },
    logout: vi.fn(),
  }),
}));

describe('mobile navigation focus management', () => {
  it('enters and traps the drawer, then restores the actual opener', async () => {
    window.matchMedia = vi.fn().mockImplementation((query: string) => ({
      matches: query === '(max-width: 800px)',
      media: query,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));
    render(<MemoryRouter><ThemeProvider><LanguageProvider><Routes><Route element={<AppShell/>}><Route index element={<p>Content</p>}/></Route></Routes></LanguageProvider></ThemeProvider></MemoryRouter>);
    const openers = screen.getAllByRole('button', { name: 'Open navigation' });
    const opener = openers[openers.length - 1];
    const actions = userEvent.setup();
    await actions.click(opener);

    const dialog = screen.getByRole('dialog', { name: 'Primary navigation' });
    expect(screen.getByRole('button', { name: 'Close navigation' })).toHaveFocus();
    expect(document.querySelector('.app-content')).toHaveProperty('inert', true);
    const last = screen.getByRole('button', { name: 'Sign out' });
    last.focus();
    fireEvent.keyDown(document, { key: 'Tab' });
    expect(screen.getByRole('button', { name: 'Close navigation' })).toHaveFocus();

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(opener).toHaveFocus();
    expect(dialog).not.toHaveAttribute('aria-modal');
    expect(document.querySelector('.app-content')).toHaveProperty('inert', false);
  });
});
