import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { api, ApiError, setCsrfToken } from '../lib/api';
import { useLanguage } from './LanguageContext';
import type { Language, User } from '../types';

type UserUpdate = User | ((current: User) => User);

interface AuthContextValue {
  user: User | null;
  loading: boolean;
  login: (username: string, password: string) => Promise<User>;
  logout: () => Promise<void>;
  refresh: () => Promise<void>;
  updateUser: (update: UserUpdate) => void;
  changeLanguage: (language: Language) => Promise<void>;
  clearSession: () => void;
}

const AuthContext = createContext<AuthContextValue | null>(null);

export function AuthProvider({ children }: { children: ReactNode }) {
  const [user, setUser] = useState<User | null>(null);
  const [loading, setLoading] = useState(true);
  const { language, setLanguage } = useLanguage();
  const generation = useRef(0);
  const languageRef = useRef(language);

  useEffect(() => { languageRef.current = language; }, [language]);

  const clearSession = useCallback(() => {
    generation.current += 1;
    setCsrfToken('');
    setUser(null);
    setLoading(false);
  }, []);

  const refresh = useCallback(async () => {
    const requestGeneration = generation.current;
    try {
      const auth = await api.auth.me();
      if (requestGeneration !== generation.current) return;
      setCsrfToken(auth.csrf_token);
      // A language switch may be newer than the user snapshot returned by this request.
      setUser((current) => current ? { ...auth.user, language: current.language } : auth.user);
    } catch (error) {
      if (requestGeneration === generation.current && error instanceof ApiError && error.status === 401) clearSession();
      throw error;
    }
  }, [clearSession]);

  useEffect(() => {
    let active = true;
    const requestGeneration = generation.current;
    api.auth.me()
      .then((auth) => {
        if (!active || requestGeneration !== generation.current) return;
        setCsrfToken(auth.csrf_token);
        setLanguage(auth.user.language);
        languageRef.current = auth.user.language;
        setUser(auth.user);
      })
      .catch(() => {
        if (!active || requestGeneration !== generation.current) return;
        setCsrfToken('');
        setUser(null);
      })
      .finally(() => {
        if (active && requestGeneration === generation.current) setLoading(false);
      });
    window.addEventListener('mezd:unauthorized', clearSession);
    return () => {
      active = false;
      window.removeEventListener('mezd:unauthorized', clearSession);
    };
  }, [clearSession, setLanguage]);

  const login = useCallback(async (username: string, password: string) => {
    const requestGeneration = ++generation.current;
    setLoading(true);
    try {
      const auth = await api.auth.login(username, password);
      if (requestGeneration === generation.current) {
        setLanguage(auth.user.language);
        languageRef.current = auth.user.language;
        setUser(auth.user);
      }
      return auth.user;
    } finally {
      if (requestGeneration === generation.current) setLoading(false);
    }
  }, [setLanguage]);

  const logout = useCallback(async () => {
    const requestGeneration = ++generation.current;
    try {
      await api.auth.logout();
      if (requestGeneration === generation.current) clearSession();
    } finally {
      if (requestGeneration === generation.current) setLoading(false);
    }
  }, [clearSession]);

  const changeLanguage = useCallback(async (next: Language) => {
    const previous = languageRef.current;
    const requestGeneration = ++generation.current;
    languageRef.current = next;
    setLanguage(next);
    try {
      await api.me.language(next);
      if (requestGeneration === generation.current) {
        setUser((current) => current ? { ...current, language: next } : current);
      }
    } catch (error) {
      if (requestGeneration === generation.current) {
        languageRef.current = previous;
        setLanguage(previous);
        setUser((current) => current ? { ...current, language: previous } : current);
      }
      throw error;
    }
  }, [setLanguage]);

  const updateUser = useCallback((update: UserUpdate) => {
    setUser((current) => {
      if (!current) return current;
      return typeof update === 'function' ? update(current) : update;
    });
  }, []);

  const value = useMemo(() => ({
    user, loading, login, logout, refresh, updateUser, changeLanguage, clearSession,
  }), [user, loading, login, logout, refresh, updateUser, changeLanguage, clearSession]);
  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useAuth() {
  const context = useContext(AuthContext);
  if (!context) throw new Error('useAuth must be used within AuthProvider');
  return context;
}
