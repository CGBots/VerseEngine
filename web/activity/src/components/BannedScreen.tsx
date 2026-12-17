import { useEffect, useState } from 'react';
import { api, type BanInfo, type CharacterView, type SessionInfo } from '../api';
import type { Translator } from '../i18n';
import { banText } from '../admin/banModel';
import { playerPictureUrl } from '../map/player';
import { CharacterPanel } from './CharacterPanel';
import { DeleteCharacter } from './DeleteCharacter';
import { MyData } from './MyData';

/**
 * Joueur banni de l'univers : le motif et la fin du bannissement, sa fiche (lecture seule), l'envoi
 * de ses données et la suppression de son personnage. Le reste de l'activité lui est fermé.
 */
export function BannedScreen({ t, session, ban, locale, onDeleted }: { t: Translator; session: SessionInfo; ban: BanInfo; locale: string; onDeleted: () => void }) {
  const [character, setCharacter] = useState<CharacterView | null>(null);
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    let alive = true;
    api<CharacterView>('/me/character')
      .then((c) => alive && setCharacter(c))
      .catch(() => undefined)
      .finally(() => alive && setLoaded(true));
    return () => {
      alive = false;
    };
  }, []);
  return (
    <div className="banned-screen">
      <section className="banned-notice" role="alert">
        <h2>{t('activity_ui__ban_title', { universe: session.universe?.name ?? '' })}</h2>
        <p><strong>{banText(t, ban, locale)}</strong></p>
        <p>{ban.reason ? t('activity_ui__ban_reason', { reason: ban.reason }) : t('activity_ui__ban_no_reason')}</p>
        <p className="muted">{t('activity_ui__ban_help')}</p>
      </section>
      {character && <CharacterPanel character={character} avatarUrl={playerPictureUrl(session.user, character)} t={t} onResync={() => undefined} />}
      <div className="banned-tools">
        <MyData t={t} />
        {loaded && character && <DeleteCharacter t={t} name={character.name} onDeleted={onDeleted} />}
      </div>
    </div>
  );
}
