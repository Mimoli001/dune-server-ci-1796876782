import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { LanguageProvider } from '../context/LanguageContext';
import AiPage from '../pages/admin/AiPage';
import { ApiError } from '../lib/api';

const mocks = vi.hoisted(() => ({ overview: vi.fn(), chat: vi.fn() }));
vi.mock('../context/AuthContext', () => ({
  useAuth: () => ({ user: { username: 'admin' } }),
}));
vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>();
  return { ...actual, api: { admin: mocks } };
});

describe('read-only AI composer recovery', () => {
  it('preserves a failed message and retries without duplicating the user message', async () => {
    mocks.overview.mockResolvedValue({ ai_enabled: true });
    mocks.chat.mockRejectedValueOnce(new ApiError('offline', 0, null, 'network_error')).mockResolvedValueOnce({ message: 'answer', conversation_id: 'conversation' });
    const actions = userEvent.setup();
    render(<LanguageProvider><AiPage/></LanguageProvider>);
    const composer = await screen.findByRole('textbox');
    await waitFor(() => expect(composer).toBeEnabled());
    await actions.type(composer, 'hello');
    await actions.click(screen.getByRole('button', { name: 'Send message' }));

    const retry = await screen.findByRole('button', { name: 'Retry message' });
    expect(composer).toHaveValue('hello');
    expect(document.querySelectorAll('.chat-message.user .message-bubble')).toHaveLength(1);
    await actions.click(retry);
    expect(await screen.findByText('answer')).toBeInTheDocument();
    expect(composer).toHaveValue('');
    expect(document.querySelectorAll('.chat-message.user .message-bubble')).toHaveLength(1);
    expect(mocks.chat).toHaveBeenCalledTimes(2);
    expect(mocks.chat).toHaveBeenNthCalledWith(1, 'hello', 'en', undefined);
    expect(mocks.chat).toHaveBeenNthCalledWith(2, 'hello', 'en', undefined);
  });
});
