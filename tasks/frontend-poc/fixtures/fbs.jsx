import fbs from 'fbs';
export const Label = ({user}) => <fbs desc="welcome">
    Welcome &amp; hello <fbs:param name="user">{user}</fbs:param>!
  </fbs>;
