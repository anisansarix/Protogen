import {
  correlationGroupLabel,
  formatContracts,
  formatLots,
  formatPctFromFraction,
  formatPrice,
  formatUsd,
} from '../lib/format';
import type { SignalTicketItem } from '../types/domain';

interface SignalDeskViewProps {
  tickets: SignalTicketItem[];
  onApproveManual: (ticket: SignalTicketItem) => void;
  onSkip: (ticketId: string) => void;
}

export function SignalDeskView({ tickets, onApproveManual, onSkip }: SignalDeskViewProps) {
  return (
    <div className="space-y-5">
      <div>
        <h1 id="main-heading" tabIndex={-1} className="text-2xl font-semibold tracking-tight">
          Signal &amp; Execution Desk
        </h1>
        <p className="mt-1 text-sm text-[var(--ink-secondary)]">
          Actual dollar risk is always derived from the floored size (contracts or lots) and
          fee-inclusive loss per unit ($0.00 when skipped or blocked).
        </p>
      </div>

      <div className="rounded-lg border border-[var(--border-hair)] bg-[var(--bg-surface)]">
        <div
          tabIndex={0}
          role="region"
          aria-labelledby="tickets-caption"
          className="pg-table-wrapper"
        >
          <table className="pg-table">
            <caption id="tickets-caption" className="visually-hidden">
              Actionable multi-instrument signal tickets with exact floored risk
            </caption>
            <thead>
              <tr>
                <th scope="col">Instrument</th>
                <th scope="col">Side</th>
                <th scope="col">Entry</th>
                <th scope="col">Stop-Loss</th>
                <th scope="col">Take-Profit</th>
                <th scope="col">Size</th>
                <th scope="col">Actual risk</th>
                <th scope="col">Group / USD</th>
                <th scope="col">News</th>
                <th scope="col">Actions</th>
              </tr>
            </thead>
            <tbody>
              {tickets.map((ticket) => {
                const isFutures = ticket.assetClass === 'futures';
                const zeroSize = Number(ticket.finalLotSize) <= 0;
                const blocked =
                  ticket.newsStatus === 'blocked' || zeroSize || ticket.status !== 'pending';
                return (
                  <tr key={ticket.id}>
                    <th scope="row">
                      <div>{ticket.symbol}</div>
                      <div className="text-xs font-normal text-[var(--ink-secondary)]">
                        {ticket.strategyId}
                      </div>
                    </th>
                    <td data-label="Side">
                      <span
                        className={`font-semibold ${
                          ticket.direction === 'long'
                            ? 'text-[var(--safe-fg)]'
                            : 'text-[var(--halt-fg)]'
                        }`}
                      >
                        {ticket.direction === 'long' ? 'Long' : 'Short'}
                      </span>
                    </td>
                    <td data-label="Entry" className="font-num">
                      {formatPrice(ticket.symbol, ticket.entryPrice)}
                    </td>
                    <td data-label="Stop-Loss" className="font-num">
                      {formatPrice(ticket.symbol, ticket.stopLoss)}
                    </td>
                    <td data-label="Take-Profit" className="font-num">
                      {formatPrice(ticket.symbol, ticket.takeProfit)}
                    </td>
                    <td data-label="Size" className="font-num font-semibold">
                      {isFutures
                        ? `${formatContracts(ticket.finalLotSize)} ct`
                        : formatLots(ticket.finalLotSize)}
                    </td>
                    <td data-label="Actual risk" className="font-num font-semibold">
                      <div>{formatUsd(ticket.actualRiskUsd)}</div>
                      {ticket.estimatedRtFeesUsd && Number(ticket.estimatedRtFeesUsd) > 0 && (
                        <div className="text-[11px] font-normal text-[var(--ink-secondary)]">
                          incl. {formatUsd(ticket.estimatedRtFeesUsd)} fees
                        </div>
                      )}
                    </td>
                    <td data-label="Group / USD" className="font-num text-xs">
                      {ticket.correlationGroup
                        ? correlationGroupLabel(ticket.correlationGroup)
                        : formatPctFromFraction(ticket.usdExposureDeltaPct, 2, true)}
                    </td>
                    <td data-label="News">
                      {ticket.newsStatus === 'blocked' ? (
                        <span className="inline-flex rounded-full border border-[var(--halt-border)] bg-[var(--halt-bg)] px-2 py-0.5 text-xs font-semibold text-[var(--halt-fg)]">
                          Blocked
                        </span>
                      ) : (
                        <span className="inline-flex rounded-full border border-[var(--safe-border)] bg-[var(--safe-bg)] px-2 py-0.5 text-xs font-semibold text-[var(--safe-fg)]">
                          {isFutures ? 'Allowed' : 'Clear'}
                        </span>
                      )}
                      {ticket.skipReason && (
                        <div className="mt-1 max-w-52 text-xs text-[var(--ink-secondary)]">
                          {ticket.skipReason}
                        </div>
                      )}
                    </td>
                    <td data-label="Actions">
                      {ticket.status === 'pending' ? (
                        <div className="flex flex-wrap gap-1.5">
                          <button
                            type="button"
                            disabled={blocked}
                            aria-label={`Log manual execution for ${ticket.symbol}`}
                            onClick={() => onApproveManual(ticket)}
                            className="rounded border border-[var(--accent-brand)] bg-[var(--accent-brand)] px-2.5 py-1 text-xs font-semibold text-white disabled:cursor-not-allowed disabled:border-[var(--border-hair)] disabled:bg-[var(--bg-subtle)] disabled:text-[var(--ink-muted)]"
                          >
                            Manual Log
                          </button>
                          <button
                            type="button"
                            aria-label={`Skip ${ticket.symbol} ticket`}
                            onClick={() => onSkip(ticket.id)}
                            className="rounded border border-[var(--border-hair)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs font-medium text-[var(--ink-primary)] hover:bg-[var(--bg-subtle)]"
                          >
                            Skip
                          </button>
                        </div>
                      ) : (
                        <span className="text-xs font-medium text-[var(--ink-secondary)]">
                          {ticket.status === 'approved_manual'
                            ? 'Logged manually'
                            : ticket.status === 'sent_demo'
                              ? 'Sent to Demo'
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
      </div>
    </div>
  );
}
