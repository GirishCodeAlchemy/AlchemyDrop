import { render, screen } from '@testing-library/react';
import { PlaceholderPage } from '@shared/PlaceholderPage';

describe('desktop entry', () => {
  it('renders the placeholder page', () => {
    render(<PlaceholderPage title="desktop" />);
    expect(screen.getByRole('heading', { name: /AlchemyDrop · desktop/ })).toBeInTheDocument();
  });
});
