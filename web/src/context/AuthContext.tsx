import { createContext, useCallback, useContext, useEffect, useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import { api, setCsrfToken } from '../lib/api';
import { useLanguage } from './LanguageContext';
import type { User } from '../types';

interface AuthContextValue {
  user: User | null;
  loading: boolean;
  login: (username: string, password: string) => Promise<User>;
  logout: () => Promise<void>;
  refresh: () => Promise<void>;
  updateUser: (user: User) => void;
}

const AuthContext = createContext<AuthContextValue | null>(null);

export function AuthProvider({ children }: { children: ReactNode }) {
  const [user, setUser] = useState<User | null>(null);
  const [loading, setLoading] = useState(true);
  const { setLanguage } = useLanguage();

  const refresh = useCallback(async () => {
    const auth = await api.auth.me();
    setCsrfToken(auth.csrf_token);
    setLanguage(auth.user.language);
    setUser(auth.user);
  }, [setLanguage]);

  useEffect(() => {
    let active = true;
    api.auth.me()
      .then((auth) => {
        if (!active) return;
        setCsrfToken(auth.csrf_token);
        setLanguage(auth.user.language);
        setUser(auth.user);
      })
      .catch(() => { if (active) setUser(null); })
      .finally(() => { if (active) setLoading(false); });
    const unauthorized = () => { setCsrfToken(''); setUser(null); };
    window.addEventListener('mezd:unauthorized', unauthorized);
    return () => { active = false; window.removeEventListener('mezd:unauthorized', unauthorized); };
  }, [setLanguage]);

  const login = useCallback(async (username: string, password: string) => {
    const auth = await api.auth.login(username, password);
    setLanguage(auth.user.language);
    setUser(auth.user);
    return auth.user;
  }, [setLanguage]);

  const logout = useCallback(async () => {
    try { await api.auth.logout(); } finally { setUser(null); }
  }, []);

  const updateUser = useCallback((next: User) => setUser(next), []);
  const value = useMemo(() => ({ user, loading, login, logout, refresh, updateUser }), [user, loading, login, logout, refresh, updateUser]);
  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useAuth() {
  const context = useContext(AuthContext);
  if (!context) throw new Error('useAuth must be used within AuthProvider');
  return context;
}
