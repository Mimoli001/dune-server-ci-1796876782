import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { Brand, Icon } from '../../components/Icon';
import { Badge, Button, Card, Notice, PageHeader, Spinner } from '../../components/ui';
import { useAuth } from '../../context/AuthContext';
import { useLanguage } from '../../context/LanguageContext';
import { api } from '../../lib/api';
import { errorMessage } from '../../lib/format';
import { useRemoteData } from '../../hooks/useRemoteData';

interface ChatMessage {
  id: number;
  role: 'user' | 'assistant';
  text: string;
}

export default function AiPage() {
  const { user } = useAuth();
  const { t, language } = useLanguage();
  const availability = useRemoteData(api.admin.overview);
  const aiEnabled = availability.data?.ai_enabled === true;
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [conversationId, setConversationId] = useState<string>();
  const [input, setInput] = useState('');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const counter = useRef(0);
  const bottomRef = useRef<HTMLDivElement>(null);

  useEffect(() => { bottomRef.current?.scrollIntoView({ behavior: 'smooth', block: 'nearest' }); }, [messages, loading]);

  const send = async (event?: FormEvent, suggestion?: string) => {
    event?.preventDefault();
    const text = (suggestion || input).trim();
    if (!text || loading || !aiEnabled) return;
    setInput(''); setError(''); setLoading(true);
    setMessages((current) => [...current, { id: ++counter.current, role: 'user', text }]);
    try {
      const response = await api.admin.chat(text, language, conversationId);
      if (response.conversation_id) setConversationId(response.conversation_id);
      setMessages((current) => [...current, { id: ++counter.current, role: 'assistant', text: response.message }]);
    } catch (reason) { setError(errorMessage(reason)); } finally { setLoading(false); }
  };

  return <div className="page ai-page">
    <PageHeader eyebrow={t('ai.eyebrow')} title={t('ai.title')} subtitle={t('ai.subtitle')}/>
    {Boolean(availability.error) && <Notice tone="warning">{t('ai.availabilityError')} <Button variant="secondary" size="sm" onClick={availability.reload}>{t('common.retry')}</Button></Notice>}
    {availability.data && !aiEnabled && <Notice tone="warning">{t('ai.disabled')}</Notice>}
    <Card className="ai-chat-card">
      <div className="ai-chat-top"><div><span className="ai-avatar"><Icon name="spark"/></span><div><strong>Mezd AI</strong><span><i/>{t('ai.readOnly')}</span></div></div><Badge tone={availability.data && !aiEnabled ? 'neutral' : 'purple'} dot={false}>{t(availability.data && !aiEnabled ? 'common.disabled' : 'ai.readOnlyBadge')}</Badge></div>
      <div className="chat-messages" aria-live="polite">
        {messages.length === 0 && <div className="chat-welcome"><span className="welcome-ai"><Brand compact/></span><h2>{t('ai.welcome')}</h2><p>{t('ai.welcomeText')}</p><div className="suggestions">{[t('ai.suggestion1'), t('ai.suggestion2'), t('ai.suggestion3')].map((suggestion) => <button key={suggestion} onClick={() => send(undefined, suggestion)} disabled={!aiEnabled || loading}><Icon name="spark" size={15}/>{suggestion}<Icon name="arrow" size={15}/></button>)}</div></div>}
        {messages.map((message) => <div className={`chat-message ${message.role}`} key={message.id}><span className={`message-avatar ${message.role}`}>{message.role === 'assistant' ? <Icon name="spark" size={17}/> : user?.username.slice(0, 1).toUpperCase()}</span><div className="message-body"><div className="message-bubble">{message.text}</div></div></div>)}
        {loading && <div className="chat-message assistant"><span className="message-avatar assistant"><Icon name="spark" size={17}/></span><div className="thinking"><Spinner size={16}/><span>{t('ai.thinking')}</span><i/><i/><i/></div></div>}
        <div ref={bottomRef}/>
      </div>
      <div className="chat-composer-wrap">{error && <Notice tone="error" onClose={() => setError('')}>{error}</Notice>}<form className="chat-composer" onSubmit={send}><label className="sr-only" htmlFor="ai-message">{t('ai.placeholder')}</label><textarea id="ai-message" rows={1} value={input} onChange={(event) => setInput(event.target.value)} onKeyDown={(event) => { if (event.key === 'Enter' && !event.shiftKey) { event.preventDefault(); send(); } }} placeholder={t('ai.placeholder')} maxLength={8000} disabled={!aiEnabled}/><Button type="submit" icon="send" disabled={!input.trim() || loading || !aiEnabled} aria-label={t('ai.send')}>{t('ai.send')}</Button></form><p className="ai-disclaimer"><Icon name="info" size={14}/>{t('ai.disclaimer')}</p></div>
    </Card>
  </div>;
}
