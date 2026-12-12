import { render, screen } from '@testing-library/react';
import { PlaceholderPage } from '@shared/PlaceholderPage';

describe('receiver entry', () => {
  it('renders the placeholder page', () => {
    render(<PlaceholderPage title="receiver" healthUrl="/healthz" />);
    expect(screen.getByRole('heading', { name: /AlchemyDrop · receiver/ })).toBeInTheDocument();
  });
});
