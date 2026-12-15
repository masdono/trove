<script lang="ts">
  import { onMount } from 'svelte';
  import { clusterStore, nodesStore } from '$stores/cluster';
  import { api, type ClusterStatus, type NodeStatus } from '$api';
  import { formatBytes, formatDuration, formatNumber } from '$lib/utils';
  import {
    Server,
    Database,
    Users,
    Activity,
    AlertTriangle,
    CheckCircle,
    XCircle,
    TrendingUp,
    TrendingDown,
    RefreshCw,
    ExternalLink,
  } from 'lucide-svelte';

  let clusterStatus: ClusterStatus | null = null;
  let nodes: NodeStatus[] = [];
  let loading = true;
  let refreshing = false;

  async function loadData() {
    loading = true;
    try {
      [clusterStatus, nodes] = await Promise.all([
        api.getClusterStatus(),
        api.getClusterNodes(),
      ]);
    } catch (error) {
      console.error('Failed to load dashboard data:', error);
    } finally {
      loading = false;
    }
  }

  async function refresh() {
    refreshing = true;
    await loadData();
    refreshing = false;
  }

  onMount(() => {
    loadData();
    
    // Subscribe to real-time updates
    const unsubscribe = clusterStore.subscribe(status => {
      clusterStatus = status;
    });
    
    return unsubscribe;
  });

  function getStatusIcon(status: string) {
    switch (status) {
      case 'healthy': return CheckCircle;
      case 'degraded': return AlertTriangle;
      case 'critical': return XCircle;
      default: return Activity;
    }
  }

  function getStatusColor(status: string) {
    switch (status) {
      case 'healthy': return 'text-green-600 bg-green-100';
      case 'degraded': return 'text-amber-600 bg-amber-100';
      case 'critical': return 'text-red-600 bg-red-100';
      default: return 'text-surface-600 bg-surface-100';
    }
  }

  function getRoleColor(role: string) {
    switch (role) {
      case 'leader': return 'text-primary-600 bg-primary-100';
      case 'follower': return 'text-blue-600 bg-blue-100';
      case 'learner': return 'text-surface-600 bg-surface-100';
      default: return 'text-surface-600 bg-surface-100';
    }
  }
</script>

<div class="space-y-6 animate-in">
  <!-- Page Header -->
  <div class="flex items-center justify-between">
    <div>
      <h1 class="text-2xl font-bold text-surface-900">Cluster Overview</h1>
      <p class="text-surface-500 mt-1">Monitor your Redis-Svelte cluster health and performance</p>
    </div>
    <button class="btn-secondary" on:click={refresh} disabled={refreshing}>
      <RefreshCw class="w-5 h-5" class:animate-spin={refreshing} />
      <span>Refresh</span>
    </button>
  </div>

  {#if loading}
    <div class="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-4 gap-6">
      {#each [1,2,3,4] as _}
        <div class="metric-card animate-pulse">
          <div class="h-8 bg-surface-200 rounded w-3/4"></div>
          <div class="h-4 bg-surface-200 rounded w-1/2 mt-2"></div>
        </div>
      {/each}
    </div>
  {:else}
    <!-- Metrics Cards -->
    <div class="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-4 gap-6">
      <div class="metric-card">
        <div class="flex items-center justify-between">
          <div>
            <p class="metric-label">Cluster Status</p>
            <div class="flex items-center gap-2 mt-1">
              <span class="w-3 h-3 rounded-full" class:getStatusColor={clusterStatus?.status}></span>
              <span class="metric-value capitalize">{clusterStatus?.status || 'unknown'}</span>
            </div>
          </div>
          <Server class="w-12 h-12 text-primary-500 opacity-50" />
        </div>
      </div>

      <div class="metric-card">
        <p class="metric-label">Leader</p>
        <p class="metric-value font-mono text-sm">{clusterStatus?.leaderId?.slice(0, 8) || 'unknown'}</p>
        <p class="metric-label mt-2">Term: {clusterStatus?.term || 0}</p>
      </div>

      <div class="metric-card">
        <p class="metric-label">Quorum</p>
        <div class="flex items-baseline gap-1">
          <span class="metric-value">{clusterStatus?.voters.reachable || 0}</span>
          <span class="text-surface-500">/ {clusterStatus?.voters.configured || 0}</span>
        </div>
        <p class="metric-label mt-2">Required: {clusterStatus?.voters.required || 0}</p>
      </div>

      <div class="metric-card">
        <p class="metric-label">Replicas Ready</p>
        <div class="flex items-baseline gap-1">
          <span class="metric-value">{clusterStatus?.replicas.ready || 0}</span>
          <span class="text-surface-500">/ {clusterStatus?.replicas.desired || 0}</span>
        </div>
        <p class="metric-label mt-2">{clusterStatus?.writeAvailable ? 'Writable' : 'Read-only'}</p>
      </div>
    </div>

    <!-- Cluster Health & Nodes -->
    <div class="grid grid-cols-1 lg:grid-cols-2 gap-6">
      <!-- Cluster Health -->
      <div class="card">
        <div class="card-header">
          <h2 class="text-lg font-semibold text-surface-900">Cluster Health</h2>
        </div>
        <div class="card-body space-y-4">
          <div class="flex items-center justify-between">
            <div>
              <p class="text-sm text-surface-500">Control Database</p>
              <p class="font-medium capitalize">{clusterStatus?.controlDb || 'unknown'}</p>
            </div>
            <span class="badge" class:badge-success={clusterStatus?.controlDb === 'available'} class:badge-danger={clusterStatus?.controlDb === 'unavailable'} class:badge-warning={clusterStatus?.controlDb === 'degraded'}>
              {clusterStatus?.controlDb || 'unknown'}
            </span>
          </div>

          <div class="flex items-center justify-between">
            <div>
              <p class="text-sm text-surface-500">Write Availability</p>
              <p class="font-medium">{clusterStatus?.writeAvailable ? 'Available' : 'Unavailable'}</p>
            </div>
            <span class="badge" class:badge-success={clusterStatus?.writeAvailable} class:badge-danger={!clusterStatus?.writeAvailable}>
              {clusterStatus?.writeAvailable ? 'Yes' : 'No'}
            </span>
          </div>

          <div class="flex items-center justify-between">
            <div>
              <p class="text-sm text-surface-500">Open Incidents</p>
              <p class="font-medium">
                {clusterStatus?.openIncidents.critical || 0} critical, {clusterStatus?.openIncidents.warning || 0} warning
              </p>
            </div>
            {#if (clusterStatus?.openIncidents.critical || 0) > 0 || (clusterStatus?.openIncidents.warning || 0) > 0}
              <span class="badge badge-warning">
                {(clusterStatus?.openIncidents.critical || 0) + (clusterStatus?.openIncidents.warning || 0)} active
              </span>
            {/if}
          </div>

          {#if clusterStatus?.reasons && clusterStatus.reasons.length > 0}
            <div class="pt-4 border-t border-surface-200">
              <p class="text-sm font-medium text-surface-700 mb-2">Status Reasons</p>
              <ul class="space-y-1 text-sm text-surface-600">
                {#each clusterStatus.reasons as reason}
                  <li class="flex items-center gap-2">
                    <AlertTriangle class="w-4 h-4 text-amber-500 flex-shrink-0" />
                    {reason}
                  </li>
                {/each}
              </ul>
            </div>
          {/if}

          <div class="pt-4 border-t border-surface-200 flex items-center justify-between text-sm text-surface-500">
            <span>Last updated: {clusterStatus?.observedAt ? new Date(clusterStatus.observedAt).toLocaleTimeString() : 'never'}</span>
            <span>Age: {clusterStatus?.ageMs || 0}ms</span>
          </div>
        </div>
      </div>

      <!-- Nodes Overview -->
      <div class="card">
        <div class="card-header flex items-center justify-between">
          <h2 class="text-lg font-semibold text-surface-900">Nodes</h2>
          <a href="/nodes" class="text-sm text-primary-600 hover:text-primary-700 flex items-center gap-1">
            View all
            <ExternalLink class="w-4 h-4" />
          </a>
        </div>
        <div class="card-body p-0">
          <div class="table-container">
            <table class="table">
              <thead>
                <tr>
                  <th>Node</th>
                  <th>Role</th>
                  <th>Health</th>
                  <th>Lag</th>
                  <th>Memory</th>
                  <th>Clients</th>
                </tr>
              </thead>
              <tbody>
                {#each nodes.slice(0, 10) as node}
                  <tr>
                    <td class="font-mono text-sm">{node.id.slice(0, 12)}...</td>
                    <td>
                      <span class="badge" class:getRoleColor={node.role}>
                        {node.role}
                      </span>
                    </td>
                    <td>
                      <span class="badge" 
                        class:badge-success={node.health === 'healthy'}
                        class:badge-warning={node.health === 'degraded'}
                        class:badge-danger={node.health === 'critical'}
                        class:badge-info={node.health === 'unknown'}
                      >
                        {node.health}
                      </span>
                    </td>
                    <td class="font-mono text-sm">
                      {formatDuration(node.replicationLagMs)}
                    </td>
                    <td class="font-mono text-sm">
                      {formatBytes(node.memory.used)} / {formatBytes(node.memory.total)}
                    </td>
                    <td class="font-mono text-sm">{formatNumber(node.clients)}</td>
                  </tr>
                {/each}
                {#if nodes.length === 0}
                  <tr>
                    <td colspan="6" class="text-center py-8 text-surface-500">No nodes found</td>
                  </tr>
                {/if}
              </tbody>
            </table>
          </div>
        </div>
      </div>
    </div>

    <!-- Quick Actions -->
    <div class="card">
      <div class="card-header">
        <h2 class="text-lg font-semibold text-surface-900">Quick Actions</h2>
      </div>
      <div class="card-body">
        <div class="grid grid-cols-1 md:grid-cols-3 gap-4">
          <a href="/nodes" class="card p-4 hover:bg-surface-50 transition-colors border-surface-200">
            <Server class="w-8 h-8 text-primary-600 mb-2" />
            <h3 class="font-medium text-surface-900">Manage Nodes</h3>
            <p class="text-sm text-surface-500 mt-1">Add, remove, or promote nodes</p>
          </a>
          <a href="/keys" class="card p-4 hover:bg-surface-50 transition-colors border-surface-200">
            <Database class="w-8 h-8 text-primary-600 mb-2" />
            <h3 class="font-medium text-surface-900">Browse Keys</h3>
            <p class="text-sm text-surface-500 mt-1">Inspect and manage key data</p>
          </a>
          <a href="/operations" class="card p-4 hover:bg-surface-50 transition-colors border-surface-200">
            <Activity class="w-8 h-8 text-primary-600 mb-2" />
            <h3 class="font-medium text-surface-900">Operations</h3>
            <p class="text-sm text-surface-500 mt-1">Run maintenance operations</p>
          </a>
        </div>
      </div>
    </div>
  {/if}
</div>