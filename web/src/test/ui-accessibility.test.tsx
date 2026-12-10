import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { CopyButton, Modal } from '../components/ui';
import { LanguageProvider } from '../context/LanguageContext';

function withLanguage(children: React.ReactNode) {
  return <LanguageProvider>{children}</LanguageProvider>;
}

describe('dialog and clipboard accessibility', () => {
  it('focuses enabled controls, traps Tab, makes the background inert and restores focus', () => {
    const openerText = 'Open dialog';
    const modal = <Modal title="Example" onClose={() => undefined} footer={<button>Last action</button>}>
      <input aria-label="Disabled" disabled/>
      <input aria-label="Hidden" type="hidden"/>
      <input aria-label="Enabled field"/>
    </Modal>;
    const view = render(withLanguage(<><button>{openerText}</button>{null}</>));
    const opener = screen.getByRole('button', { name: openerText });
    opener.focus();
    view.rerender(withLanguage(<><button>{openerText}</button>{modal}</>));

    const field = screen.getByRole('textbox', { name: 'Enabled field' });
    expect(field).toHaveFocus();
    expect(view.container).toHaveAttribute('aria-hidden', 'true');
    expect(view.container.inert).toBe(true);
    const last = screen.getByRole('button', { name: 'Last action' });
    last.focus();
    fireEvent.keyDown(document, { key: 'Tab' });
    expect(screen.getByRole('button', { name: 'Close' })).toHaveFocus();
    fireEvent.keyDown(document, { key: 'Tab', shiftKey: true });
    expect(last).toHaveFocus();

    view.rerender(withLanguage(<><button>{openerText}</button>{null}</>));
    expect(opener).toHaveFocus();
    expect(view.container.inert).toBe(false);
    expect(view.container).not.toHaveAttribute('aria-hidden');
  });

  it('always removes clipboard fallback elements and cleans up its status timer', async () => {
    vi.useFakeTimers();
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: vi.fn().mockRejectedValue(new Error('denied')) } });
    Object.defineProperty(document, 'execCommand', { configurable: true, value: vi.fn(() => false) });
    const view = render(withLanguage(<CopyButton value="secret"/>));
    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.getByRole('button', { name: 'Copy failed' })).toBeInTheDocument();
    expect(document.querySelector('textarea')).toBeNull();
    view.unmount();
    expect(() => vi.runAllTimers()).not.toThrow();
    vi.useRealTimers();
  });
});
