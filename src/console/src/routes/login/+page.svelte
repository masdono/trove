<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { authStore, isAuthenticated } from '$stores/auth';
  import { Lock, Mail, AlertCircle, Eye, EyeOff, Loader } from 'lucide-svelte';

  let email = '';
  let password = '';
  let mfaCode = '';
  let showMfa = false;
  let showPassword = false;
  let error = '';
  let loading = false;

  // Redirect if already authenticated
  $: if ($isAuthenticated) {
    goto('/');
  }

  async function handleLogin() {
    error = '';
    loading = true;
    
    try {
      await authStore.login(email, password, mfaCode || undefined);
      
      if (showMfa) {
        // MFA required
        showMfa = true;
        loading = false;
        return;
      }
      
      goto('/');
    } catch (e: any) {
      if (e.message.includes('MFA') || e.message.includes('mfa')) {
        showMfa = true;
      }
      error = e.message;
      loading = false;
    }
  }

  function togglePassword() {
    showPassword = !showPassword;
  }
</script>

<div class="min-h-screen flex items-center justify-center bg-surface-50 px-4">
  <div class="w-full max-w-md">
    <div class="text-center mb-8">
      <div class="inline-flex items-center justify-center w-16 h-16 bg-primary-600 rounded-2xl mb-6">
        <Lock class="w-8 h-8 text-white" />
      </div>
      <h1 class="text-2xl font-bold text-surface-900">Sign in to Redis-Svelte</h1>
      <p class="text-surface-500 mt-2">Management Console</p>
    </div>

    <div class="card">
      <div class="card-body">
        {#if error}
          <div class="mb-6 p-4 bg-red-50 border border-red-200 rounded-lg flex items-center gap-3 text-red-700">
            <AlertCircle class="w-5 h-5 flex-shrink-0" />
            <span class="text-sm">{error}</span>
          </div>
        {/if}

        <form on:submit|preventDefault={handleLogin} class="space-y-5">
          <div>
            <label for="email" class="label">Email</label>
            <div class="relative">
              <Mail class="absolute left-3 top-1/2 -translate-y-1/2 w-5 h-5 text-surface-400" />
              <input
                id="email"
                type="email"
                bind:value={email}
                class="input pl-10"
                placeholder="admin@example.com"
                required
                autocomplete="email"
                disabled={loading}
              />
            </div>
          </div>

          <div>
            <label for="password" class="label">Password</label>
            <div class="relative">
              <Lock class="absolute left-3 top-1/2 -translate-y-1/2 w-5 h-5 text-surface-400" />
              <input
                id="password"
                type={showPassword ? 'text' : 'password'}
                bind:value={password}
                class="input pl-10 pr-12"
                placeholder="••••••••"
                required
                autocomplete="current-password"
                disabled={loading}
              />
              <button
                type="button"
                class="absolute right-3 top-1/2 -translate-y-1/2 text-surface-400 hover:text-surface-600"
                on:click={togglePassword}
                disabled={loading}
              >
                {showPassword ? <EyeOff class="w-5 h-5" /> : <Eye class="w-5 h-5" />}
              </button>
            </div>
          </div>

          {#if showMfa}
            <div class="animate-in">
              <label for="mfa" class="label">MFA Code</label>
              <input
                id="mfa"
                type="text"
                bind:value={mfaCode}
                class="input text-center tracking-widest text-lg"
                placeholder="000000"
                maxlength="6"
                required
                autocomplete="one-time-code"
                disabled={loading}
              />
              <p class="text-xs text-surface-500 mt-1 text-center">Enter the 6-digit code from your authenticator app</p>
            </div>
          {/if}

          <button
            type="submit"
            class="btn-primary w-full py-3"
            disabled={loading}
          >
            {loading ? (
              <>
                <Loader class="w-5 h-5 animate-spin" />
                <span>Signing in...</span>
              </>
            ) : (
              'Sign in'
            )}
          </button>
        </form>

        <div class="mt-6 pt-6 border-t border-surface-200 text-center text-sm text-surface-500">
          <p>Demo credentials: admin@example.com / admin123</p>
        </div>
      </div>
    </div>

    <p class="text-center text-sm text-surface-500 mt-6">
      Redis-Svelte Management Console v0.1.0
    </p>
  </div>
</div>