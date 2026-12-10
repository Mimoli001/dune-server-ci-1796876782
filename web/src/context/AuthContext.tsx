import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { api, ApiError, setCsrfToken } from '../lib/api';
import { useLanguage } from './LanguageContext';
import type { AuthResponse, Language, User } from '../types';

type UserUpdate = User | ((current: User) => User);

interface AuthContextValue {
  user: User | null;
  loading: boolean;
  startupError: unknown;
  sessionExpired: boolean;
  login: (username: string, password: string) => Promise<User>;
  logout: () => Promise<void>;
  refresh: () => Promise<void>;
  retryStartup: () => Promise<void>;
  updateUser: (update: UserUpdate) => void;
  changeLanguage: (language: Language) => Promise<void>;
  clearSession: (expired?: boolean) => void;
}

const AuthContext = createContext<AuthContextValue | null>(null);

export function AuthProvider({ children }: { children: ReactNode }) {
  const [user, setUser] = useState<User | null>(null);
  const [loading, setLoading] = useState(true);
  const [startupError, setStartupError] = useState<unknown>(null);
  const [sessionExpired, setSessionExpired] = useState(false);
  const { language, setLanguage } = useLanguage();
  const generation = useRef(0);
  const sessionGeneration = useRef(0);
  const userRef = useRef<User | null>(null);
  const languageRef = useRef(language);
  const confirmedLanguage = useRef<Language>(language);
  const languageGeneration = useRef(0);
  const languagePending = useRef(0);
  const languageQueue = useRef<Promise<void>>(Promise.resolve());

  useEffect(() => { languageRef.current = language; }, [language]);
  useEffect(() => { userRef.current = user; }, [user]);

  const clearSession = useCallback((expired = false) => {
    generation.current += 1;
    sessionGeneration.current += 1;
    languageGeneration.current += 1;
    languagePending.current = 0;
    setCsrfToken('');
    userRef.current = null;
    setUser(null);
    setSessionExpired(expired);
    setStartupError(null);
    setLoading(false);
  }, []);

  const applyAuth = useCallback((auth: AuthResponse) => {
    setCsrfToken(auth.csrf_token);
    // An auth snapshot can predate an optimistic, still-running language mutation.
    const nextLanguage = languagePending.current > 0 ? languageRef.current : auth.user.language;
    if (languagePending.current === 0) confirmedLanguage.current = auth.user.language;
    languageRef.current = nextLanguage;
    setLanguage(nextLanguage);
    const nextUser = { ...auth.user, language: nextLanguage };
    userRef.current = nextUser;
    setUser(nextUser);
  }, [setLanguage]);

  const refresh = useCallback(async () => {
    // Every refresh gets a new generation: an older response can never win a race.
    const requestGeneration = ++generation.current;
    try {
      const auth = await api.auth.me();
      if (requestGeneration !== generation.current) return;
      applyAuth(auth);
    } catch (error) {
      if (requestGeneration === generation.current && error instanceof ApiError && error.status === 401) {
        clearSession(userRef.current !== null);
      }
      throw error;
    }
  }, [applyAuth, clearSession]);

  const retryStartup = useCallback(async () => {
    const requestGeneration = ++generation.current;
    setLoading(true);
    setStartupError(null);
    try {
      const auth = await api.auth.me();
      if (requestGeneration !== generation.current) return;
      applyAuth(auth);
      setSessionExpired(false);
    } catch (error) {
      if (requestGeneration !== generation.current) return;
      if (error instanceof ApiError && error.status === 401) {
        // A logged-out startup is normal; only network/server failures are retryable errors.
        clearSession(false);
      } else {
        setCsrfToken('');
        userRef.current = null;
        setUser(null);
        setStartupError(error);
        setLoading(false);
      }
      return;
    } finally {
      if (requestGeneration === generation.current) setLoading(false);
    }
  }, [applyAuth, clearSession]);

  useEffect(() => {
    void retryStartup();
    const unauthorized = () => clearSession(userRef.current !== null);
    window.addEventListener('mezd:unauthorized', unauthorized);
    return () => window.removeEventListener('mezd:unauthorized', unauthorized);
  }, [clearSession, retryStartup]);

  const login = useCallback(async (username: string, password: string) => {
    const requestGeneration = ++generation.current;
    sessionGeneration.current += 1;
    languageGeneration.current += 1;
    languagePending.current = 0;
    setLoading(true);
    setStartupError(null);
    try {
      const auth = await api.auth.login(username, password);
      if (requestGeneration === generation.current) {
        applyAuth(auth);
        setSessionExpired(false);
      }
      return auth.user;
    } finally {
      if (requestGeneration === generation.current) setLoading(false);
    }
  }, [applyAuth]);

  const logout = useCallback(async () => {
    const requestGeneration = ++generation.current;
    try {
      await api.auth.logout();
      if (requestGeneration === generation.current) clearSession(false);
    } finally {
      if (requestGeneration === generation.current) setLoading(false);
    }
  }, [clearSession]);

  const changeLanguage = useCallback(async (next: Language) => {
    const sequence = ++languageGeneration.current;
    const requestSession = sessionGeneration.current;
    languagePending.current += 1;
    languageRef.current = next;
    setLanguage(next);

    const operation = languageQueue.current.catch(() => undefined).then(async () => {
      if (requestSession !== sessionGeneration.current) return;
      try {
        // Serialize writes so the server receives preferences in the user's click order.
        await api.me.language(next);
        confirmedLanguage.current = next;
        if (sequence === languageGeneration.current && requestSession === sessionGeneration.current) {
          setUser((current) => current ? { ...current, language: next } : current);
        }
      } catch (error) {
        if (sequence === languageGeneration.current && requestSession === sessionGeneration.current) {
          const confirmed = confirmedLanguage.current;
          languageRef.current = confirmed;
          setLanguage(confirmed);
          setUser((current) => current ? { ...current, language: confirmed } : current);
        }
        throw error;
      } finally {
        languagePending.current = Math.max(0, languagePending.current - 1);
      }
    });
    languageQueue.current = operation.catch(() => undefined);
    return operation;
  }, [setLanguage]);

  const updateUser = useCallback((update: UserUpdate) => {
    setUser((current) => {
      if (!current) return current;
      const next = typeof update === 'function' ? update(current) : update;
      userRef.current = next;
      return next;
    });
  }, []);

  const value = useMemo(() => ({
    user,
    loading,
    startupError,
    sessionExpired,
    login,
    logout,
    refresh,
    retryStartup,
    updateUser,
    changeLanguage,
    clearSession,
  }), [user, loading, startupError, sessionExpired, login, logout, refresh, retryStartup, updateUser, changeLanguage, clearSession]);
  return <AuthContext.Provider value={value}>{children}</AuthContext.Provider>;
}

export function useAuth() {
  const context = useContext(AuthContext);
  if (!context) throw new Error('useAuth must be used within AuthProvider');
  return context;
}
