import type { SharedCard } from "@contract";

import { dateTime } from "./record";
import { SettingsRow } from "./SettingsControls";
import type { SharedCardError } from "./settingsState";
import { creatingLinkNote, SharedLink } from "./ShareDialog";

export interface SharedCardsProps {
  cards: SharedCard[];
  creating: string | null;
  removing: string | null;
  error: SharedCardError | null;
  onRemove: (card: SharedCard) => void;
}

export function SharedCardRow({
  card,
  creating,
  removing,
  error,
  onRemove,
}: Omit<SharedCardsProps, "cards"> & { card: SharedCard }) {
  const waiting = creating === card.cardId;
  return (
    <SettingsRow
      title={card.title}
      sentence={`${card.projectName} - shared ${dateTime(card.sharedAtMs)} from the GitHub account ${card.account}`}
      error={error?.cardId === card.cardId ? error.message : null}
      control={
        !waiting && (
          <button
            type="button"
            className="btn danger"
            disabled={removing !== null}
            aria-label={`Remove the link of ${card.title}`}
            onClick={() => onRemove(card)}
          >
            {removing === card.cardId ? "Removing..." : "Remove link"}
          </button>
        )
      }
    >
      {waiting ? <span className="share-creating">{creatingLinkNote}</span> : <SharedLink shared={card} />}
    </SettingsRow>
  );
}

export function SharedCardsList({ cards, ...actions }: SharedCardsProps) {
  if (cards.length === 0) {
    return null;
  }
  return (
    <section className="shared-cards" aria-label="Shared cards">
      <h4 className="shared-cards-title">Shared cards</h4>
      <p className="settings-intro">
        Anyone with one of these links can read that card. Remove link deletes the copy on GitHub.
      </p>
      <div className="settings-group">
        {cards.map((card) => (
          <SharedCardRow key={card.cardId} card={card} {...actions} />
        ))}
      </div>
    </section>
  );
}
