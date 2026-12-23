import React, {forwardRef} from 'react';
const Label = React.memo(({text}) => <span>{text}</span>);
export default React.memo(forwardRef(function Item({title}, ref) {
  return <section ref={ref}><Label text={title} /></section>;
}));
