import { writable, derived } from 'svelte/store';
import type { User, Session } from '$api/types';

interface AuthState {
  user: User | null;
  sessions: Session[];
  isAuthenticated: boolean;
  isLoading: boolean;
  token: string | null;
}

const initialState: AuthState = {
  user: null,
  sessions: [],
  isAuthenticated: false,
  isLoading: true,
  token: null,
};

export const authStore = (() => {
  const { subscribe, set, update } = writable<AuthState>(initialState);

  async function initialize() {
    update(s => ({ ...s, isLoading: true }));

    // Try to restore session from token
    const token = localStorage.getItem('auth_token');
    if (token) {
      try {
        const response = await fetch('/api/v1/auth/me', {
          headers: { 'Authorization': `Bearer ${token}` },
        });
        if (response.ok) {
          const user = await response.json();
          set({
            user,
            sessions: [],
            isAuthenticated: true,
            isLoading: false,
            token,
          });
          return;
        }
      } catch (e) {
        // Token invalid, clear it
        localStorage.removeItem('auth_token');
      }
    }

    set({ ...initialState, isLoading: false });
  }

  async function login(email: string, password: string, mfaCode?: string) {
    update(s => ({ ...s, isLoading: true }));

    const response = await fetch('/api/v1/auth/login', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email, password, mfa_code: mfaCode }),
    });

    const data = await response.json();

    if (!response.ok) {
      update(s => ({ ...s, isLoading: false }));
      throw new Error(data.detail || 'Login failed');
    }

    localStorage.setItem('auth_token', data.access_token);
    
    set({
      user: data.user,
      sessions: [],
      isAuthenticated: true,
      isLoading: false,
      token: data.access_token,
    });

    // Fetch sessions
    await fetchSessions();
  }

  async function logout() {
    const token = localStorage.getItem('auth_token');
    if (token) {
      try {
        await fetch('/api/v1/auth/logout', {
          method: 'POST',
          headers: { 'Authorization': `Bearer ${token}` },
        });
      } catch (e) {
        // Ignore logout errors
      }
    }

    localStorage.removeItem('auth_token');
    set(initialState);
  }

  async function fetchSessions() {
    const token = localStorage.getItem('auth_token');
    if (!token) return;

    try {
      const response = await fetch('/api/v1/auth/me/sessions', {
        headers: { 'Authorization': `Bearer ${token}` },
      });
      if (response.ok) {
        const sessions = await response.json();
        update(s => ({ ...s, sessions }));
      }
    } catch (e) {
      console.error('Failed to fetch sessions:', e);
    }
  }

  async function revokeSession(sessionId: string) {
    const token = localStorage.getItem('auth_token');
    if (!token) return;

    await fetch(`/api/v1/auth/me/sessions/${sessionId}`, {
      method: 'DELETE',
      headers: { 'Authorization': `Bearer ${token}` },
    });

    await fetchSessions();
  }

  async function revokeAllSessions() {
    const token = localStorage.getItem('auth_token');
    if (!token) return;

    await fetch('/api/v1/auth/logout-all', {
      method: 'POST',
      headers: { 'Authorization': `Bearer ${token}` },
    });

    await fetchSessions();
  }

  async function updateProfile(data: Partial<User>) {
    const token = localStorage.getItem('auth_token');
    if (!token) throw new Error('Not authenticated');

    const response = await fetch('/api/v1/auth/me', {
      method: 'PATCH',
      headers: {
        'Content-Type': 'application/json',
        'Authorization': `Bearer ${token}`,
      },
      body: JSON.stringify(data),
    });

    if (response.ok) {
      const user = await response.json();
      update(s => ({ ...s, user }));
    }
  }

  return {
    subscribe,
    initialize,
    login,
    logout,
    fetchSessions,
    revokeSession,
    revokeAllSessions,
    updateProfile,
    get token() {
      let current: AuthState;
      subscribe(s => current = s)();
      return current?.token;
    },
  };
})();

// Derived stores
export const user = derived(authStore, $store => $store.user);
export const isAuthenticated = derived(authStore, $store => $store.isAuthenticated);
export const isLoading = derived(authStore, $store => $store.isLoading);
export const userRole = derived(user, $user => {
  if (!$user) return 'viewer';
  const roleHierarchy = ['viewer', 'operator', 'admin', 'identity_admin', 'auditor'];
  return $user.roles.reduce((highest, role) => 
    roleHierarchy.indexOf(role) > roleHierarchy.indexOf(highest) ? role : highest
  , 'viewer');
});

export function hasRole(requiredRoles: string[]) {
  return derived(userRole, $role => {
    const roleHierarchy = ['viewer', 'operator', 'admin', 'identity_admin', 'auditor'];
    const userIndex = roleHierarchy.indexOf($role);
    return requiredRoles.some(role => userIndex >= roleHierarchy.indexOf(role));
  });
}