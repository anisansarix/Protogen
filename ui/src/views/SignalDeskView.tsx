import { useState } from 'react';
import { Inbox } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import {
  Empty,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from '@/components/ui/empty';
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group';
import { SemanticBadge } from '@/components/StatusBadge';
import {
  formatContracts,
  formatLots,
  formatPrice,
  formatUsd,
} from '@/lib/format';
import type { SignalTicketItem } from '@/types/domain';

interface SignalDeskViewProps {
  tickets: SignalTicketItem[];
  onApproveManual: (ticket: SignalTicketItem) => void;
  onSkip: (ticketId: string) => void;
}

type TicketFilter = 'all' | 'pending' | 'blocked' | 'resolved';

export function SignalDeskView({ tickets, onApproveManual, onSkip }: SignalDeskViewProps) {
  const [filter, setFilter] = useState<TicketFilter>('all');

  const filtered = tickets.filter((ticket) => {
    const isBlocked = ticket.newsStatus === 'blocked' || Number(ticket.finalLotSize) <= 0;
    if (filter === 'pending') {
      return ticket.status === 'pending' && !isBlocked;
    }
    if (filter === 'blocked') {
      return isBlocked;
    }
    if (filter === 'resolved') {
      return ticket.status !== 'pending';
    }
    return true;
  });

  function handleFilterChange(values: string[]) {
    const next = values[0];
    if (next === 'all' || next === 'pending' || next === 'blocked' || next === 'resolved') {
      setFilter(next);
    }
  }

  return (
    <div className="flex flex-col gap-5">
      <header className="flex flex-wrap items-center justify-between gap-3">
        <h1
          id="main-heading"
          tabIndex={-1}
          className="text-xl font-semibold tracking-tight text-foreground sm:text-2xl"
        >
          Signals
        </h1>

        <ToggleGroup
          value={[filter]}
          onValueChange={handleFilterChange}
          spacing={0}
          variant="outline"
          aria-label="Filter signal tickets"
        >
          <ToggleGroupItem value="all">All</ToggleGroupItem>
          <ToggleGroupItem value="pending">Actionable</ToggleGroupItem>
          <ToggleGroupItem value="blocked">Blocked</ToggleGroupItem>
          <ToggleGroupItem value="resolved">Done</ToggleGroupItem>
        </ToggleGroup>
      </header>

      {filtered.length === 0 ? (
        <Card className="p-0">
          <Empty className="py-12">
            <EmptyHeader>
              <EmptyMedia variant="icon">
                <Inbox aria-hidden="true" />
              </EmptyMedia>
              <EmptyTitle>No signals</EmptyTitle>
            </EmptyHeader>
          </Empty>
        </Card>
      ) : (
        <Card className="p-0">
          <div
            tabIndex={0}
            role="region"
            aria-labelledby="tickets-caption"
            className="pg-table-wrapper"
          >
            <table className="pg-table">
              <caption id="tickets-caption" className="visually-hidden">
                Signal tickets
              </caption>
              <thead>
                <tr>
                  <th scope="col">Symbol</th>
                  <th scope="col">Side</th>
                  <th scope="col">Entry</th>
                  <th scope="col">SL</th>
                  <th scope="col">TP</th>
                  <th scope="col">Size</th>
                  <th scope="col">Risk</th>
                  <th scope="col">Status</th>
                  <th scope="col">Actions</th>
                </tr>
              </thead>
              <tbody>
                {filtered.map((ticket) => {
                  const isFutures = ticket.assetClass === 'futures';
                  const zeroSize = Number(ticket.finalLotSize) <= 0;
                  const blocked =
                    ticket.newsStatus === 'blocked' || zeroSize || ticket.status !== 'pending';
                  return (
                    <tr key={ticket.id}>
                      <th scope="row">
                        <div className="font-medium text-foreground">{ticket.symbol}</div>
                        <div className="text-[11px] font-normal text-muted-foreground">
                          {ticket.strategyId}
                        </div>
                      </th>
                      <td data-label="Side">
                        <SemanticBadge tone={ticket.direction === 'long' ? 'safe' : 'halt'}>
                          {ticket.direction === 'long' ? 'Long' : 'Short'}
                        </SemanticBadge>
                      </td>
                      <td data-label="Entry" className="font-num">
                        {formatPrice(ticket.symbol, ticket.entryPrice)}
                      </td>
                      <td data-label="SL" className="font-num">
                        {formatPrice(ticket.symbol, ticket.stopLoss)}
                      </td>
                      <td data-label="TP" className="font-num">
                        {formatPrice(ticket.symbol, ticket.takeProfit)}
                      </td>
                      <td data-label="Size" className="font-num font-medium">
                        {isFutures
                          ? `${formatContracts(ticket.finalLotSize)} ct`
                          : formatLots(ticket.finalLotSize)}
                      </td>
                      <td data-label="Risk" className="font-num font-medium">
                        {formatUsd(ticket.actualRiskUsd)}
                      </td>
                      <td data-label="Status">
                        {ticket.newsStatus === 'blocked' ? (
                          <SemanticBadge tone="halt">Blocked</SemanticBadge>
                        ) : zeroSize ? (
                          <SemanticBadge tone="caution">Skipped</SemanticBadge>
                        ) : (
                          <SemanticBadge tone="safe">Clear</SemanticBadge>
                        )}
                      </td>
                      <td data-label="Actions">
                        {ticket.status === 'pending' ? (
                          <div className="flex flex-wrap gap-1.5">
                            <Button
                              size="sm"
                              disabled={blocked}
                              aria-label={`Log manual execution for ${ticket.symbol}`}
                              onClick={() => onApproveManual(ticket)}
                            >
                              Log
                            </Button>
                            <Button
                              size="sm"
                              variant="outline"
                              aria-label={`Skip ${ticket.symbol} ticket`}
                              onClick={() => onSkip(ticket.id)}
                            >
                              Skip
                            </Button>
                          </div>
                        ) : (
                          <span className="text-xs text-muted-foreground">
                            {ticket.status === 'approved_manual'
                              ? 'Logged'
                              : ticket.status === 'sent_demo'
                                ? 'Sent'
                                : 'Skipped'}
                          </span>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </Card>
      )}
    </div>
  );
}
