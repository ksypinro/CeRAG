require "json"
require_relative "lib/money"

# Billing logic.
module Billing
  RATE = 0.2

  # An invoice.
  class Invoice < Base
    include Comparable

    def initialize(total)
      @total = total
    end

    def tax
      compute(@total) * RATE
    end

    def self.parse(text)
      new(JSON.parse(text))
    end
  end
end
