//
// Copyright (c) 2026 tecbeat
//
// This file is part of mailboxd, a fork of the Bichon email archiving
// project.
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU Affero General Public License for more details.
//
// You should have received a copy of the GNU Affero General Public License
// along with this program.  If not, see <http://www.gnu.org/licenses/>.

import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { http, HttpResponse } from 'msw';
import { describe, expect, it, vi } from 'vitest';

import { renderWithProviders } from '@/test/utils';
import { makeSysConfig, server } from '@/test/server';

vi.mock('@/components/layout/page-header', () => ({ PageHeader: () => null }));
const { toast } = vi.hoisted(() => ({ toast: vi.fn() }));
vi.mock('@/hooks/use-toast', () => ({ toast }));

import ServerConfigurationsPage from '../index';

const BASE = 'http://localhost:15630';

describe('MCP toggle', () => {
  it('turns the endpoint on through the settings API', async () => {
    let sent: unknown;
    server.use(
      http.put(`${BASE}/api/v1/mcp-settings`, async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json({ enabled: true, managed_by_env: false });
      }),
    );
    renderWithProviders(<ServerConfigurationsPage />);

    const toggle = await screen.findByRole('switch', { name: 'MCP endpoint' });
    expect(toggle).not.toBeChecked();
    await userEvent.click(toggle);

    await waitFor(() => expect(toggle).toBeChecked());
    expect(sent).toEqual({ enabled: true });
  });

  it('is locked while MAILBOXD_MCP_ENABLED is set', async () => {
    server.use(
      http.get(`${BASE}/api/v1/system-configurations`, () =>
        HttpResponse.json(makeSysConfig({ mailboxd_mcp_enabled: true })),
      ),
      http.get(`${BASE}/api/v1/mcp-settings`, () =>
        HttpResponse.json({ enabled: true, managed_by_env: true }),
      ),
    );
    renderWithProviders(<ServerConfigurationsPage />);

    const toggle = await screen.findByRole('switch', { name: 'MCP endpoint' });
    await waitFor(() => expect(toggle).toBeChecked());
    expect(toggle).toBeDisabled();
    expect(screen.getByText(/set by the environment variable/)).toBeInTheDocument();
  });
});
